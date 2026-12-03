"""Lightweight External-Data Bootstrap APK builder & ADB deployer for >2 GiB games.

Solves the Android >2 GiB single-APK / ZIP32 practical limit for large KiriKiri2/Z
games (e.g. Sickly Days 3.35 GB, Shuumatsu no Hana 4.34 GB, Clover Days, etc.):

1. Builds a lightweight (~15-20 MB) standalone signed Bootstrap APK from
   ``templates/krkrsdl2.apk`` with a tiny embedded ``assets/data.xp3`` containing:
   - Bootstrap ``startup.tjs`` (mounts external ``data.xp3>`` + ``patch*.xp3>`` +
     ``voice.xp3>`` + ``evimage.xp3>`` + ``fgimage.xp3>`` + ``bg.xp3>`` + ``bgm.xp3>``
     from ``/sdcard/Android/data/<pkg>/files/`` or ``/data/user/0/<pkg>/files/``,
     chains into the real game's ``startup.tjs``, or renders a clean on-screen
     instruction screen if external data has not been pushed yet)
   - ``Override.tjs`` (``krkr2_compat.tjs``)
   - Optional ``galaapk_config.tjs``
   - Bundled CJK font (``galaapk_font.*``, zlib-compressed in XP3 segment)
2. Provides ``deploy_external_data_via_adb()`` to compute the exact game XP3 file list
   (excluding ``.rar``/``.zip``/``.7z`` backups, ``.sig``, and Win32 ``.exe``/``.dll``)
   and push them to ``/sdcard/Android/data/<pkg>/files/``.
"""
from __future__ import annotations

import dataclasses
import hashlib
import json
import os
import re
import shlex
import struct
import subprocess
import uuid
import zipfile
import zlib
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Sequence

from .apk_signer import AlignedZipWriter, sign_apk_v2
from .axml_patcher import patch_arsc, patch_manifest
from .builder import (
    COMPAT_SHIM_PATH,
    TEMPLATE_APP_NAME,
    TEMPLATE_ICONS,
    TEMPLATE_PACKAGE,
    _pick_bundled_font,
    _render_icon_png,
    make_package_name,
)
from .detector import BACKUP_ARCHIVE_EXTS, GameInfo, detect_game
from .device_probe import find_adb
from .dex_patcher import patch_dex_set_krkrsdl2_path
from .external_activity import BASE_ACTIVITY, EXTERNAL_ACTIVITY, EXTERNAL_MANIFEST, make_external_activity_dex
from .xp3_patcher import XP3_MAGIC, _make_xp3_file_entry

# Standard KiriKiri extra archives mounted automatically when present on device
DEFAULT_MOUNT_XP3S: tuple[str, ...] = (
    "patch.xp3",
    "patch2.xp3",
    "patch3.xp3",
    "patch4.xp3",
    "patch_append1.xp3",
    "patch_append1_evx.xp3",
    "upgrade.xp3",
    "voice.xp3",
    "evimage.xp3",
    "eventx.xp3",
    "fgimage.xp3",
    "bg.xp3",
    "bgm.xp3",
    "se.xp3",
    "movie.xp3",
    "system.xp3",
    "scenario.xp3",
    "rule.xp3",
)

WIN32_EXCLUDED_EXTS = frozenset({
    ".exe", ".dll", ".tpm", ".bat", ".cmd", ".lnk", ".url", ".msi", ".sig",
})
EXTRA_BACKUP_EXTS = BACKUP_ARCHIVE_EXTS | frozenset({".tar", ".gz", ".xz"})


@dataclass
class BootstrapApkResult:
    """Summary of a built External-Data Bootstrap APK."""

    output_apk: str
    package_name: str
    app_name: str
    apk_size_bytes: int
    bootstrap_xp3_size_bytes: int
    embedded_entries: List[str] = field(default_factory=list)
    external_data_dir: str = ""
    expected_xp3_files: List[str] = field(default_factory=list)
    included_abis: List[str] = field(default_factory=list)
    bundled_font: Optional[str] = None

    @property
    def apk_size_mb(self) -> float:
        return self.apk_size_bytes / (1024 * 1024)

    def to_dict(self) -> Dict[str, Any]:
        return {
            **dataclasses.asdict(self),
            "apk_size_mb": round(self.apk_size_mb, 2),
        }


@dataclass
class DeployFileItem:
    """Single XP3 file scheduled for or pushed via ADB."""

    filename: str
    local_path: str
    remote_path: str
    size_bytes: int
    status: str = "planned"  # "planned", "pushed", "failed"
    error: Optional[str] = None

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


@dataclass
class ExternalDeployResult:
    """Result or dry-run plan for ADB external XP3 deployment."""

    serial: str
    package_name: str
    game_dir: str
    remote_dir: str
    dry_run: bool
    files: List[DeployFileItem] = field(default_factory=list)
    excluded_backups: List[str] = field(default_factory=list)
    excluded_win32: List[str] = field(default_factory=list)
    total_push_bytes: int = 0
    excluded_bytes: int = 0
    commands: List[List[str]] = field(default_factory=list)
    success: bool = True
    error: Optional[str] = None

    def to_dict(self) -> Dict[str, Any]:
        return {
            "serial": self.serial,
            "package_name": self.package_name,
            "game_dir": self.game_dir,
            "remote_dir": self.remote_dir,
            "dry_run": self.dry_run,
            "files": [f.to_dict() for f in self.files],
            "excluded_backups": list(self.excluded_backups),
            "excluded_win32": list(self.excluded_win32),
            "total_push_bytes": self.total_push_bytes,
            "excluded_bytes": self.excluded_bytes,
            "commands": [list(c) for c in self.commands],
            "success": self.success,
            "error": self.error,
        }


def _tjs_escape(value: str) -> str:
    return (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\r", "\\r")
        .replace("\n", "\\n")
    )


def _make_xp3_compressed_file_entry(
    name: str,
    data_offset: int,
    raw_data: bytes,
    comp_data: bytes,
) -> bytes:
    """Build a standard unencrypted XP3 'File' chunk with zlib-compressed segment."""
    name_u16 = name.encode("utf-16le")
    name_chars = len(name_u16) // 2

    # info chunk: flags(0=unencrypted), orig_size, comp_size, name_len, name_utf16le
    info_body = struct.pack("<IQQH", 0, len(raw_data), len(comp_data), name_chars) + name_u16
    info_chunk = b"info" + struct.pack("<Q", len(info_body)) + info_body

    # segm chunk: flags(1=zlib compressed), offset, orig_size, comp_size
    segm_body = struct.pack("<IQQQ", 1, data_offset, len(raw_data), len(comp_data))
    segm_chunk = b"segm" + struct.pack("<Q", len(segm_body)) + segm_body

    # adlr chunk: adler32 of uncompressed data
    adlr_body = struct.pack("<I", zlib.adler32(raw_data) & 0xFFFFFFFF)
    adlr_chunk = b"adlr" + struct.pack("<Q", len(adlr_body)) + adlr_body

    file_body = info_chunk + segm_chunk + adlr_chunk
    return b"File" + struct.pack("<Q", len(file_body)) + file_body


def build_bootstrap_xp3_bytes(
    files: Dict[str, bytes],
    *,
    compress_threshold: int = 65536,
) -> bytes:
    """Build a minimal, valid, unencrypted XP3 v1 archive in memory.

    Small text scripts use ``xp3_patcher._make_xp3_file_entry`` (uncompressed);
    large binary payloads (e.g. bundled CJK fonts) use standard XP3 zlib segment
    compression so the Bootstrap APK stays lightweight (~15-20 MB).
    """
    data_start = 19  # 11-byte XP3_MAGIC + 8-byte index offset
    payload = bytearray()
    index_raw = bytearray()
    cur_off = data_start

    for fname, raw_data in files.items():
        if len(raw_data) >= compress_threshold:
            comp_data = zlib.compress(raw_data, level=6)
            if len(comp_data) < len(raw_data):
                index_raw += _make_xp3_compressed_file_entry(
                    fname, cur_off, raw_data, comp_data
                )
                payload += comp_data
                cur_off += len(comp_data)
                continue
        index_raw += _make_xp3_file_entry(fname, cur_off, raw_data)
        payload += raw_data
        cur_off += len(raw_data)

    comp_index = zlib.compress(bytes(index_raw), level=6)
    index_block = struct.pack("<BQQ", 1, len(comp_index), len(index_raw)) + comp_index

    header = XP3_MAGIC + struct.pack("<Q", cur_off)
    return header + bytes(payload) + index_block


def generate_bootstrap_startup_tjs(
    package_name: str,
    app_name: str,
    extra_xp3_names: Optional[Sequence[str]] = None,
) -> str:
    """Generate the bootstrap ``startup.tjs`` embedded inside the lightweight APK.

    At launch on Android:
    1. Checks ``/sdcard/Android/data/<pkg>/files/data.xp3`` and
       ``/data/user/0/<pkg>/files/data.xp3`` (plus ``/storage/emulated/0/...``).
    2. Mounts ``data.xp3>`` + any ``patch*.xp3>`` + ``voice.xp3>`` + ``evimage.xp3>`` +
       ``fgimage.xp3>`` + ``bg.xp3>`` + ``bgm.xp3>`` + discovered game XP3s.
    3. Chains cleanly into the real external game's ``startup.tjs``.
    4. If external ``data.xp3`` is not pushed yet, displays a clear on-screen
       instruction screen (never crashes) with the exact target directory.
    """
    mount_list: List[str] = []
    seen: set[str] = set()
    for name in list(extra_xp3_names or []) + list(DEFAULT_MOUNT_XP3S):
        low = name.lower()
        if low in ("data.xp3", "plugin.xp3") or low in seen:
            continue
        seen.add(low)
        mount_list.append(name)

    pkg_esc = _tjs_escape(package_name)
    app_esc = _tjs_escape(app_name)
    xp3_array_lines = ",\n        ".join(f'"{_tjs_escape(x)}"' for x in mount_list)

    return f'''// Auto-generated by Galaapk External-Data Bootstrap Builder
// Package : {pkg_esc}
// Game    : {app_esc}
// Purpose : Mount external >2 GiB XP3 archives from Android storage and chain
//           into the real game's startup.tjs without crashing if data is missing.

if (typeof global._galaapk_bootstrap_active != "undefined" && global._galaapk_bootstrap_active) {{
    return;
}}
global._galaapk_bootstrap_active = true;

global._galaapk_extPkg = "{pkg_esc}";
global._galaapk_extAppName = "{app_esc}";
global._galaapk_extPrimaryDir = "/sdcard/Android/data/{pkg_esc}/files/";
global._galaapk_extCandidateDirs = [
    "/sdcard/Android/data/{pkg_esc}/files/",
    "/storage/emulated/0/Android/data/{pkg_esc}/files/",
    "/data/user/0/{pkg_esc}/files/",
    "/data/data/{pkg_esc}/files/"
];
global._galaapk_extMountList = [
        {xp3_array_lines}
];

global._galaapk_findExternalDataDir = function() {{
    var dirs = global._galaapk_extCandidateDirs;
    for (var i = 0; i < dirs.count; i++) {{
        var d = dirs[i];
        var probes = [d, "file://." + d];
        for (var p = 0; p < probes.count; p++) {{
            var candidate = probes[p];
            try {{
                if (Storages.isExistentStorage(candidate + "data.xp3")) {{
                    return candidate;
                }}
            }} catch (e) {{}}
        }}
    }}
    return void;
}};

global._galaapk_mountAndChain = function(baseDir) {{
    Debug.message("[galaapk-bootstrap] Found external data.xp3 in: " + baseDir);

    // Mount loose directory first for save/patch overrides
    try {{
        Storages.addAutoPath(baseDir);
    }} catch (eDir) {{}}

    // Mount data.xp3>
    var dataMount = baseDir + "data.xp3>";
    try {{
        Storages.addAutoPath(dataMount);
        Debug.message("[galaapk-bootstrap] Mounted: " + dataMount);
    }} catch (eData) {{
        Debug.message("[galaapk-bootstrap] Failed to mount data.xp3>: " + eData.message);
    }}

    // Mount patch*.xp3>, voice.xp3>, evimage.xp3>, fgimage.xp3>, bg.xp3>, bgm.xp3>, etc.
    var extras = global._galaapk_extMountList;
    for (var i = 0; i < extras.count; i++) {{
        var fn = extras[i];
        var fullXp3 = baseDir + fn;
        try {{
            if (Storages.isExistentStorage(fullXp3)) {{
                var arcMount = fullXp3 + ">";
                Storages.addAutoPath(arcMount);
                Debug.message("[galaapk-bootstrap] Mounted: " + arcMount);
            }}
        }} catch (eExtra) {{}}
    }}

    // Chain cleanly into the real game's startup.tjs inside external data.xp3>
    var targetStartup = dataMount + "startup.tjs";
    if (!Storages.isExistentStorage(targetStartup)) {{
        targetStartup = baseDir + "startup.tjs";
    }}
    Debug.message("[galaapk-bootstrap] Chaining into: " + targetStartup);
    Scripts.execStorage(targetStartup);
}};

global._galaapk_showMissingDataScreen = function() {{
    Debug.message("[galaapk-bootstrap] External data.xp3 not found. Showing instruction screen.");
    var win = new Window();
    global._galaapk_bootstrapWindow = win;
    win.caption = global._galaapk_extAppName + " - External Data Setup";
    win.setInnerSize(1280, 720);

    var lay = new Layer(win, null);
    lay.setSize(1280, 720);
    lay.setPos(0, 0);
    lay.visible = true;
    lay.fillRect(0, 0, 1280, 720, 0xFF141824);

    try {{
        var face = global._galaapk_resolveValidFont(win, lay);
        if (face != "") lay.font.face = face;
    }} catch (fErr) {{}}

    var lines = [
        "Galaapk External-Data Bootstrap [E6002]",
        "Game: " + global._galaapk_extAppName,
        "",
        "External game archives (data.xp3) were not found on this device.",
        "Please copy your unencrypted .xp3 files to:",
        "  " + global._galaapk_extPrimaryDir,
        "",
        "Or push from PC via ADB:",
        "  adb push data.xp3 " + global._galaapk_extPrimaryDir,
        "",
        "Checked locations:",
        "  1) /sdcard/Android/data/" + global._galaapk_extPkg + "/files/data.xp3",
        "  2) /data/user/0/" + global._galaapk_extPkg + "/files/data.xp3",
        "",
        "[ Tap anywhere on screen to re-check after pushing files ]"
    ];

    lay.font.height = 34;
    lay.drawText(60, 54, lines[0], 0x64D2FF, 255, true);
    lay.font.height = 24;
    var y = 118;
    for (var i = 1; i < lines.count; i++) {{
        var col = (i == 5 || i == 8) ? 0xFFE066 : 0xEAECEF;
        lay.drawText(60, y, lines[i], col, 255, true);
        y += 38;
    }}

    lay.onMouseDown = function(x, y, button, shift) {{
        var found = global._galaapk_findExternalDataDir();
        if (found !== void) {{
            try {{
                global._galaapk_bootstrapWindow.visible = false;
            }} catch (eHide) {{}}
            global._galaapk_mountAndChain(found);
        }}
    }};

    win.visible = true;
}};

// Main bootstrap entry point
try {{
    Scripts.execStorage("galaapk_bootstrap_compat.tjs");
    var extDir = global._galaapk_findExternalDataDir();
    if (extDir !== void) {{
        global._galaapk_mountAndChain(extDir);
    }} else {{
        global._galaapk_showMissingDataScreen();
    }}
}} catch (bootErr) {{
    Debug.message("[galaapk-bootstrap] Boot error: " + bootErr.message);
    if (typeof global._galaapk_handleException == "undefined") throw bootErr;
    global._galaapk_handleException(bootErr);
}}
'''


def build_external_data_apk(
    template_apk: str,
    output_apk: str,
    keystore_dir: str,
    app_name: Optional[str] = None,
    package_name: Optional[str] = None,
    *,
    game_dir: Optional[str] = None,
    extra_xp3_names: Optional[Sequence[str]] = None,
    icon_path: Optional[str] = None,
    abis: Optional[Sequence[str]] = None,
    font_path: Optional[str] = None,
    include_bundled_font: bool = True,
    orientation: str = "landscape",
    config_tjs: Optional[str] = None,
) -> BootstrapApkResult:
    """Build a lightweight (~15-20 MB) signed Bootstrap APK for >2 GiB KiriKiri games.

    Unlike ``builder.build_kirikiri_apk()``, this does NOT embed multi-GB game XP3s
    into the APK and does NOT require ``game_dir`` XP3s to be unencrypted at APK
    build time. The tiny embedded ``assets/data.xp3`` contains only the bootstrap
    ``startup.tjs``, ``Override.tjs`` (``krkr2_compat.tjs``), optional
    ``galaapk_config.tjs``, and a bundled CJK font.
    """
    if not os.path.isfile(template_apk):
        raise FileNotFoundError(f"Template APK not found: {template_apk}")

    discovered_info: Optional[GameInfo] = None
    discovered_xp3s: List[str] = []
    if game_dir and os.path.isdir(game_dir):
        discovered_info = detect_game(game_dir)
        discovered_xp3s = [
            x.filename
            for x in discovered_info.xp3_files
            if x.filename.lower() != "plugin.xp3"
        ]

    final_name = app_name or (discovered_info.name if discovered_info else "Galgame")
    final_pkg = package_name or make_package_name(final_name)
    # Default to arm64-v8a so Bootstrap APK stays lightweight (~15-20 MB)
    keep_abis = set(abis) if abis else {"arm64-v8a"}

    merged_extra_xp3s: List[str] = []
    seen_xp3: set[str] = set()
    for xname in list(discovered_xp3s) + list(extra_xp3_names or []):
        low = xname.lower()
        if low == "plugin.xp3" or low in seen_xp3:
            continue
        seen_xp3.add(low)
        merged_extra_xp3s.append(xname)

    # Assemble tiny bootstrap assets/data.xp3 entries
    startup_tjs = generate_bootstrap_startup_tjs(
        package_name=final_pkg,
        app_name=final_name,
        extra_xp3_names=merged_extra_xp3s,
    )
    with open(COMPAT_SHIM_PATH, "r", encoding="utf-8") as sf:
        compat_tjs = sf.read()

    bootstrap_files: Dict[str, bytes] = {
        "startup.tjs": b"\xff\xfe" + startup_tjs.encode("utf-16le"),
        "Override.tjs": b"\xff\xfe" + compat_tjs.encode("utf-16le"),
    }
    bootstrap_files["galaapk_bootstrap_compat.tjs"] = bootstrap_files["Override.tjs"]
    if config_tjs:
        bootstrap_files["galaapk_config.tjs"] = b"\xff\xfe" + config_tjs.encode("utf-16le")

    bundled_font_arc: Optional[str] = None
    if include_bundled_font:
        font_info = discovered_info or GameInfo(
            root_dir=game_dir or ".",
            name=final_name,
            engine="KiriKiri",
            total_size=0,
        )
        chosen_font = _pick_bundled_font(font_info, font_path)
        if chosen_font:
            fext = os.path.splitext(chosen_font)[1].lower()
            bundled_font_arc = f"galaapk_font{fext}"
            with open(chosen_font, "rb") as ff:
                bootstrap_files[bundled_font_arc] = ff.read()

    bootstrap_xp3_bytes = build_bootstrap_xp3_bytes(bootstrap_files)

    os.makedirs(os.path.dirname(os.path.abspath(output_apk)), exist_ok=True)
    included_abis: set[str] = set()
    existing_libs: set[str] = set()

    with zipfile.ZipFile(template_apk, "r") as tpl, AlignedZipWriter(output_apk) as out:
        for entry in tpl.infolist():
            name = entry.filename

            # Skip old signatures and placeholder data.xp3
            if name.startswith("META-INF/") and any(
                name.endswith(ext)
                for ext in (".SF", ".RSA", ".DSA", ".EC", "MANIFEST.MF")
            ):
                continue
            if name == "assets/data.xp3":
                continue
            if name in ("classes2.dex", EXTERNAL_MANIFEST):
                raise ValueError(f"External bootstrap template already contains {name}")

            if name.startswith("lib/"):
                parts = name.split("/")
                if len(parts) >= 2:
                    if keep_abis and parts[1] not in keep_abis:
                        continue
                    included_abis.add(parts[1])
                existing_libs.add(name)

            raw = tpl.read(name)

            if name == "AndroidManifest.xml":
                if orientation == "landscape":
                    raw = patch_manifest(
                        raw,
                        TEMPLATE_PACKAGE,
                        final_pkg,
                        meta_data={
                            "SDL_ENV.SDL_IOS_ORIENTATIONS": "LandscapeLeft LandscapeRight"
                        },
                        screen_orientation=6,  # SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        activity_replacement=(BASE_ACTIVITY, EXTERNAL_ACTIVITY),
                    )
                else:
                    raw = patch_manifest(raw, TEMPLATE_PACKAGE, final_pkg,
                                         activity_replacement=(BASE_ACTIVITY, EXTERNAL_ACTIVITY))
                out.write_bytes(name, raw, compress_type=zipfile.ZIP_DEFLATED)
            elif name == "classes.dex":
                raw = patch_dex_set_krkrsdl2_path(raw)
                out.write_bytes(name, raw, compress_type=entry.compress_type)
            elif name == "resources.arsc":
                raw = patch_arsc(raw, TEMPLATE_APP_NAME, final_name, new_package=final_pkg)
                out.write_bytes(name, raw, compress_type=zipfile.ZIP_STORED, align=4)
            elif icon_path and name in TEMPLATE_ICONS:
                png_bytes = _render_icon_png(icon_path, TEMPLATE_ICONS[name])
                out.write_bytes(name, png_bytes, compress_type=zipfile.ZIP_STORED, align=4)
            elif name.endswith(".so"):
                out.write_bytes(name, raw, compress_type=zipfile.ZIP_STORED, align=16384)
            else:
                out.write_bytes(name, raw, compress_type=entry.compress_type)

        # Bundle prebuilt native krkrsdl2 plugins per included ABI (16KB-aligned)
        plugins_root = os.path.join(os.path.dirname(os.path.abspath(template_apk)), "plugins")
        for abi in sorted(included_abis):
            abi_plugin_dir = os.path.join(plugins_root, abi)
            if not os.path.isdir(abi_plugin_dir):
                continue
            for fname in sorted(os.listdir(abi_plugin_dir)):
                if not (fname.startswith("lib") and fname.endswith(".so")):
                    continue
                if fname == "libKAGParser.so":
                    continue
                arcname = f"lib/{abi}/{fname}"
                if arcname in existing_libs:
                    continue
                so_path = os.path.join(abi_plugin_dir, fname)
                if not os.path.isfile(so_path):
                    continue
                out.write_file(so_path, arcname, compress_type=zipfile.ZIP_STORED, align=16384)

        # Embed tiny bootstrap assets/data.xp3 (4-byte aligned, uncompressed)
        out.write_bytes(
            "assets/data.xp3",
            bootstrap_xp3_bytes,
            compress_type=zipfile.ZIP_STORED,
            align=4,
        )
        out.write_bytes("classes2.dex", make_external_activity_dex(), compress_type=zipfile.ZIP_DEFLATED)
        expected_names = list(merged_extra_xp3s)
        if "data.xp3" not in {name.casefold() for name in expected_names}:
            expected_names.append("data.xp3")
        external_index = {"package": final_pkg, "archives": sorted(expected_names)}
        out.write_bytes(EXTERNAL_MANIFEST, json.dumps(external_index).encode("utf-8"),
                        compress_type=zipfile.ZIP_DEFLATED)

    sign_apk_v2(output_apk, keystore_dir)

    return BootstrapApkResult(
        output_apk=os.path.abspath(output_apk),
        package_name=final_pkg,
        app_name=final_name,
        apk_size_bytes=os.path.getsize(output_apk),
        bootstrap_xp3_size_bytes=len(bootstrap_xp3_bytes),
        embedded_entries=list(bootstrap_files.keys()),
        external_data_dir=f"/sdcard/Android/data/{final_pkg}/files/",
        expected_xp3_files=merged_extra_xp3s or ["data.xp3"],
        included_abis=sorted(included_abis),
        bundled_font=bundled_font_arc,
    )


def deploy_external_data_via_adb(
    serial: str,
    package_name: str,
    game_dir: str,
    dry_run: bool = False,
    *,
    adb_path: Optional[str] = None,
    timeout_per_file: float = 600.0,
    verify_sha256: bool = True,
) -> ExternalDeployResult:
    """Compute game XP3 list (excluding backups & Win32 binaries) and push via ADB.

    Target directory on Android: ``/sdcard/Android/data/<package_name>/files/``.
    When ``dry_run=True``, computes the file list, excluded files, byte totals,
    and transfer destinations without invoking ``adb``.
    """
    root_dir = os.path.abspath(game_dir)
    if not os.path.isdir(root_dir):
        raise FileNotFoundError(f"Game directory not found: {root_dir}")
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+", package_name):
        raise ValueError("Invalid Android package name")

    remote_dir = f"/sdcard/Android/data/{package_name}/files/"
    result = ExternalDeployResult(
        serial=serial,
        package_name=package_name,
        game_dir=root_dir,
        remote_dir=remote_dir,
        dry_run=dry_run,
    )

    for entry in sorted(os.listdir(root_dir)):
        fp = os.path.join(root_dir, entry)
        if not os.path.isfile(fp):
            continue
        sz = os.path.getsize(fp)
        ext = os.path.splitext(entry)[1].lower()

        if ext in EXTRA_BACKUP_EXTS:
            result.excluded_backups.append(entry)
            result.excluded_bytes += sz
            continue

        if ext in WIN32_EXCLUDED_EXTS:
            result.excluded_win32.append(entry)
            result.excluded_bytes += sz
            continue

        if ext == ".xp3":
            if entry.lower() == "plugin.xp3":
                result.excluded_win32.append(entry)
                result.excluded_bytes += sz
                continue
            item = DeployFileItem(
                filename=entry,
                local_path=fp,
                remote_path=f"{remote_dir}{entry}",
                size_bytes=sz,
                status="planned",
            )
            result.files.append(item)
            result.total_push_bytes += sz

    adb_exe = "adb" if dry_run else (find_adb(adb_path) or "")
    if not dry_run and not adb_exe:
        result.success = False
        result.error = "ADB executable not found in PATH or standard Android SDK directories."
        return result

    mkdir_cmd = [adb_exe, "-s", serial, "shell", "mkdir", "-p", remote_dir]
    if dry_run:
        result.commands.append(mkdir_cmd)
        for item in result.files:
            result.commands.append([adb_exe, "-s", serial, "push", item.local_path, item.remote_path])
        return result

    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0

    def run(command: list[str], timeout: float) -> subprocess.CompletedProcess:
        result.commands.append(command)
        return subprocess.run(command, capture_output=True, encoding="utf-8", errors="replace",
                              timeout=timeout, creationflags=creationflags)

    try:
        mk_proc = run(mkdir_cmd, 30.0)
        if mk_proc.returncode != 0:
            result.success = False
            result.error = (mk_proc.stderr or mk_proc.stdout or "mkdir -p failed").strip()
            return result

        for item in result.files:
            temp_remote = item.remote_path + ".gala-" + uuid.uuid4().hex if verify_sha256 else item.remote_path
            remote_arg = shlex.quote(temp_remote)
            try:
                proc = run([adb_exe, "-s", serial, "push", item.local_path, temp_remote], timeout_per_file)
                if proc.returncode != 0:
                    raise RuntimeError((proc.stderr or proc.stdout or f"adb push exit {proc.returncode}").strip())
                if verify_sha256:
                    with open(item.local_path, "rb") as local:
                        expected = hashlib.file_digest(local, "sha256").hexdigest()
                    verified = run([adb_exe, "-s", serial, "shell", f"sha256sum {remote_arg}"], timeout_per_file)
                    if verified.returncode or verified.stdout.split(maxsplit=1)[:1] != [expected]:
                        raise RuntimeError(f"SHA-256 verification failed for {item.filename}")
                    published = run(
                        [adb_exe, "-s", serial, "shell", f"mv -f {remote_arg} {shlex.quote(item.remote_path)}"],
                        30.0,
                    )
                    if published.returncode:
                        raise RuntimeError((published.stderr or published.stdout).strip())
            except (OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
                item.status = "failed"
                item.error = str(exc)
                if verify_sha256:
                    try:
                        run([adb_exe, "-s", serial, "shell", f"rm -f {remote_arg}"], 8.0)
                    except (OSError, subprocess.TimeoutExpired):
                        pass
                raise RuntimeError(f"{item.filename}: {item.error}") from exc
            item.status = "pushed"
    except Exception as exc:
        result.success = False
        result.error = str(exc)

    return result
