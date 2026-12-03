"""Standalone APK builder for Galgame directories (KiriKiri2/Z via krkrsdl2)."""
from __future__ import annotations

import hashlib
import io
import os
import re
import zipfile
from typing import Callable, Optional

from PIL import Image

from .apk_signer import AlignedZipWriter, sign_apk_v2
from .axml_patcher import patch_arsc, patch_manifest
from .detector import GameInfo, detect_game, inspect_xp3
from .dex_patcher import patch_dex_set_krkrsdl2_path
from .xp3_patcher import prepare_xp3_patch, stream_patched_xp3


TEMPLATE_PACKAGE = "pw.uyjulian.krkrsdl2"
TEMPLATE_APP_NAME = "Game"
COMPAT_SHIM_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), "krkr2_compat.tjs")

# Icon paths and target pixel sizes inside krkrsdl2.apk
TEMPLATE_ICONS = {
    "res/u3.png": (48, 48),
    "res/SD.png": (72, 72),
    "res/jy.png": (96, 96),
    "res/D2.png": (144, 144),
    "res/CG.png": (192, 192),
}


def make_package_name(game_name: str, prefix: str = "com.galaapk") -> str:
    """Derive a valid deterministic Android package name from a game folder name."""
    slug = re.sub(r"[^a-z0-9]+", "", game_name.lower())
    digest = hashlib.sha1(game_name.encode("utf-8")).hexdigest()[:8]
    if not slug or slug[0].isdigit():
        slug = f"g{slug}"
    slug = slug[:20]
    return f"{prefix}.{slug}_{digest}"


def _render_icon_png(icon_path: str, size: tuple[int, int]) -> bytes:
    with Image.open(icon_path) as img:
        img = img.convert("RGBA")
        img = img.resize(size, Image.Resampling.LANCZOS)
        buf = io.BytesIO()
        img.save(buf, format="PNG")
        return buf.getvalue()


def _pick_bundled_font(info: GameInfo, explicit_font: Optional[str] = None) -> Optional[str]:
    """Select a CJK-capable font to embed in data.xp3 so text renders on any Android OEM."""
    candidates: list[str] = []
    if explicit_font:
        candidates.append(explicit_font)
    candidates.extend(info.fonts)
    win_fonts = os.path.join(os.environ.get("WINDIR", r"C:\Windows"), "Fonts")
    for wf in ("simhei.ttf", "msyh.ttc", "msgothic.ttc", "YuGothM.ttc", "malgun.ttf"):
        candidates.append(os.path.join(win_fonts, wf))
    for p in candidates:
        if p and os.path.isfile(p) and os.path.splitext(p)[1].lower() in (".ttf", ".ttc", ".otf"):
            return p
    return None


def build_kirikiri_apk(
    game_dir: str,
    template_apk: str,
    output_apk: str,
    keystore_dir: str,
    app_name: Optional[str] = None,
    package_name: Optional[str] = None,
    icon_path: Optional[str] = None,
    abis: Optional[list[str]] = None,
    font_path: Optional[str] = None,
    orientation: str = "landscape",
    config_tjs: Optional[str] = None,
    log_cb: Optional[Callable[[str], None]] = None,
) -> tuple[GameInfo, str]:
    """Package a KiriKiri2/Z game directory into a standalone signed APK."""
    log = log_cb or print
    info = detect_game(game_dir)
    if info.engine != "KiriKiri":
        raise RuntimeError(
            f"Unsupported engine '{info.engine}' for KiriKiri builder (dir: {game_dir})"
        )

    data_xp3 = next((x for x in info.xp3_files if x.filename.lower() == "data.xp3"), None)
    if data_xp3 is None:
        raise RuntimeError(f"data.xp3 not found in {game_dir}")

    if data_xp3.is_encrypted:
        raise RuntimeError(
            f"data.xp3 has {data_xp3.encrypted_files}/{data_xp3.total_files} encrypted entries. "
            "Requires decryption or an xp3filter patch before standalone packaging."
        )

    final_name = app_name or info.name
    final_pkg = package_name or make_package_name(final_name)
    keep_abis = set(abis) if abis else None

    os.makedirs(os.path.dirname(os.path.abspath(output_apk)), exist_ok=True)

    # Extra XP3 archives (patch.xp3, patch2.xp3, voice.xp3, etc.)
    extra_xp3s = [
        x
        for x in info.xp3_files
        if x.filename.lower() not in ("data.xp3", "plugin.xp3")
    ]

    log(f"[build] Game       : {final_name}")
    log(f"[build] Engine     : {info.engine}")
    log(f"[build] Package    : {final_pkg}")
    log(f"[build] data.xp3   : {data_xp3.size / (1024*1024):.1f} MB ({data_xp3.total_files} files, unencrypted)")
    if extra_xp3s:
        log(f"[build] Extra XP3  : {[x.filename for x in extra_xp3s]}")
    if info.fonts:
        log(f"[build] Fonts found: {[os.path.basename(f) for f in info.fonts]} (note: check if game needs custom font)")

    with zipfile.ZipFile(template_apk, "r") as tpl, AlignedZipWriter(output_apk) as out:
        included_abis: set[str] = set()
        existing_libs: set[str] = set()

        for entry in tpl.infolist():
            name = entry.filename

            # Skip old signatures and placeholder data.xp3
            if name.startswith("META-INF/") and any(
                name.endswith(ext) for ext in (".SF", ".RSA", ".DSA", ".EC", "MANIFEST.MF")
            ):
                continue
            if name == "assets/data.xp3":
                continue

            # Optional ABI filtering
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
                        meta_data={"SDL_ENV.SDL_IOS_ORIENTATIONS": "LandscapeLeft LandscapeRight"},
                        screen_orientation=6,  # SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                    )
                else:
                    raw = patch_manifest(raw, TEMPLATE_PACKAGE, final_pkg)
                out.write_bytes(name, raw, compress_type=zipfile.ZIP_DEFLATED)
            elif name == "classes.dex":
                raw = patch_dex_set_krkrsdl2_path(raw)
                log("[build] Patched classes.dex: KRKRSDL2_PATH -> nativeLibraryDir")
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

        # Bundle prebuilt native krkrsdl2 plugins (e.g. libwuvorbis.so, libKAGParser.so,
        # libfstat.so, libjson.so) per included ABI, 16KB-aligned and uncompressed so
        # Android PackageManager extracts them into nativeLibraryDir.
        plugins_root = os.path.join(os.path.dirname(os.path.abspath(template_apk)), "plugins")
        for abi in sorted(included_abis):
            abi_plugin_dir = os.path.join(plugins_root, abi)
            if not os.path.isdir(abi_plugin_dir):
                continue
            bundled: list[str] = []
            for fname in sorted(os.listdir(abi_plugin_dir)):
                if not (fname.startswith("lib") and fname.endswith(".so")):
                    continue
                # Skip libKAGParser.so (cross-DSO libc++abi unwind issue; pure-TJS2 KAGParser is used)
                if fname == "libKAGParser.so":
                    continue
                arcname = f"lib/{abi}/{fname}"
                if arcname in existing_libs:
                    continue
                so_path = os.path.join(abi_plugin_dir, fname)
                if not os.path.isfile(so_path):
                    continue
                out.write_file(so_path, arcname, compress_type=zipfile.ZIP_STORED, align=16384)
                bundled.append(fname)
            if bundled:
                log(f"[build] Bundled {abi} native plugins: {bundled}")

        # Inject KiriKiri2 -> krkrsdl2 compatibility shim (+ bundled font & optional config)
        # directly into the streamed assets/data.xp3 without modifying the original file on disk
        log("[build] Streaming assets/data.xp3 with Override.tjs compat shim (4-byte aligned)...")
        with open(COMPAT_SHIM_PATH, "r", encoding="utf-8") as sf:
            compat_tjs = sf.read()
        shim_bytes = b"\xff\xfe" + compat_tjs.encode("utf-16le")
        extra_patch_files: dict[str, bytes] = {"Override.tjs": shim_bytes}
        entries = {name.casefold() for name in inspect_xp3(data_xp3.path, collect_entries=True).entries}
        rename_entries: dict[str, str] = {}
        if "override.tjs" in entries:
            rename_entries["override.tjs"] = "galaapk_original_override.tjs"
            extra_patch_files["Override.tjs"] += (
                '\nScripts.execStorage("galaapk_original_override.tjs");\n'
            ).encode("utf-16le")
        patch_has_startup = any(
            "startup.tjs" in {name.casefold() for name in inspect_xp3(x.path, collect_entries=True).entries}
            for x in extra_xp3s
        )
        if "startup.tjs" in entries and not patch_has_startup:
            rename_entries["startup.tjs"] = "galaapk_original_startup.tjs"
            extra_patch_files["galaapk_bootstrap_compat.tjs"] = shim_bytes
            wrapper = """try {
    Scripts.execStorage("galaapk_bootstrap_compat.tjs");
    Scripts.execStorage("galaapk_original_startup.tjs");
} catch (err) {
    if (typeof global._galaapk_handleException == "undefined") throw err;
    global._galaapk_handleException(err);
}
"""
            extra_patch_files["startup.tjs"] = b"\xff\xfe" + wrapper.encode("utf-16le")

        if config_tjs:
            extra_patch_files["galaapk_config.tjs"] = b"\xff\xfe" + config_tjs.encode("utf-16le")

        chosen_font = _pick_bundled_font(info, font_path)
        if chosen_font:
            fext = os.path.splitext(chosen_font)[1].lower()
            font_arc = f"galaapk_font{fext}"
            with open(chosen_font, "rb") as ff:
                extra_patch_files[font_arc] = ff.read()
            log(f"[build] Bundling font into data.xp3: {os.path.basename(chosen_font)} -> {font_arc} ({len(extra_patch_files[font_arc]) / (1024*1024):.1f} MB)")

        xp3_patch = prepare_xp3_patch(
            data_xp3.path,
            extra_patch_files,
            rename_entries=rename_entries,
            normalize_narrow_scripts=True,
        )
        out.write_stream(
            "assets/data.xp3",
            xp3_patch[0],
            lambda dst: stream_patched_xp3(data_xp3.path, dst, extra_patch_files, prepared=xp3_patch),
            compress_type=zipfile.ZIP_STORED,
            align=4,
        )

        for x in extra_xp3s:
            log(f"[build] Embedding assets/{x.filename}...")
            out.write_file(x.path, f"assets/{x.filename}", compress_type=zipfile.ZIP_STORED, align=4)

    log("[build] Signing APK (APK Signature Scheme v2, RSA-2048/SHA-256)...")
    sign_apk_v2(output_apk, keystore_dir)
    final_mb = os.path.getsize(output_apk) / (1024 * 1024)
    log(f"[build] Signed APK size: {final_mb:.1f} MB")
    return info, final_pkg
