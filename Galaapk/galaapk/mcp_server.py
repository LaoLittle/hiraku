"""Pure-API FastMCP server for Galaapk (galaapk).

Exposes all project operations—game detection, XP3 binary inspection, encoding
analysis/conversion, Hiraku APK building and v2 signing,
pure-CLI ADB device/app/logcat/file control, crash report SQLite/HTTP access,
and project test execution—as fast, structured JSON MCP tools without any
screen recognition or GUI automation.

Run via stdio:
    python -m galaapk.mcp_server
"""
from __future__ import annotations

import contextlib
import dataclasses
import io
import json
import os
import re
import subprocess
import sys
import time
import urllib.request
import zipfile
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

from mcp.server.fastmcp import FastMCP

from .apk_signer import ensure_keystore, sign_apk_v2
from .builder import make_package_name
from .crash_server import CrashReportServer, CrashReportStore, default_storage_dir
from .detector import detect_game, inspect_xp3
from .device_probe import (
    find_adb,
    list_devices,
    probe_all_devices,
    probe_device,
)
from .encoding_tools import (
    convert_text_file_lossless,
    scan_directory_encodings,
    scan_xp3_encodings,
)
from .pipeline import (
    BASE_DIR,
    DEFAULT_KEYSTORE,
    DEFAULT_KRKR_ACTIVITY,
    DEFAULT_OUTPUT_DIR,
    DEFAULT_TEMPLATE,
    CrashServerController,
    ConversionConfig,
    _guard_output_path,
    analyze_game as _pipeline_analyze_game,
    classify_exception,
    deploy_apk_to_device,
    recommend_output_mode,
    run_conversion,
)

# ---------------------------------------------------------------------------
# FastMCP instance & shared state
# ---------------------------------------------------------------------------

mcp = FastMCP(
    "galaapk",
    instructions=(
        "Pure-API MCP server for Galaapk (visual novel to Hiraku Android APK "
        "porter). All tools operate directly via Python APIs, binary parsers, "
        "SQLite, and ADB CLI (no screen recognition or GUI automation)."
    ),
)

_crash_controller = CrashServerController()

APK_SIG_BLOCK_MAGIC = b"APK Sig Block 42"
DEFAULT_LIBRARY_DIR = os.environ.get("GALAAPK_LIBRARY_DIR", r"F:\gal")
DEFAULT_ADB_PATH = os.environ.get("GALAAPK_ADB_PATH") or None


# ---------------------------------------------------------------------------
# Internal helpers
# ---------------------------------------------------------------------------

def _json_safe(obj: Any) -> Any:
    """Recursively convert dataclasses, Paths, sets, and bytes to JSON-safe types."""
    if dataclasses.is_dataclass(obj) and not isinstance(obj, type):
        return {k: _json_safe(v) for k, v in dataclasses.asdict(obj).items()}
    if isinstance(obj, Path):
        return str(obj)
    if isinstance(obj, dict):
        return {str(k): _json_safe(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple, set)):
        return [_json_safe(v) for v in obj]
    if isinstance(obj, bytes):
        return obj.decode("utf-8", errors="replace")
    return obj


def _ok(data: Dict[str, Any]) -> str:
    payload = {"ok": True, **data}
    return json.dumps(_json_safe(payload), ensure_ascii=False, indent=2)


def _err(exc: BaseException, extra: Optional[Dict[str, Any]] = None) -> str:
    diag = classify_exception(exc)
    payload: Dict[str, Any] = {
        "ok": False,
        "error": {
            "code": diag.code,
            "title": diag.title,
            "reason": diag.reason,
            "suggestion": diag.suggestion,
            "details": diag.details,
        },
    }
    if extra:
        payload.update(extra)
    return json.dumps(_json_safe(payload), ensure_ascii=False, indent=2)


def _capture_stdout(fn: Callable[[], Any]) -> tuple[Any, List[str]]:
    """Run fn() with sys.stdout redirected so print() never corrupts MCP stdio."""
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        result = fn()
    lines = [line for line in buf.getvalue().splitlines() if line.strip()]
    return result, lines


def _resolve_adb(adb_path: str = "") -> str:
    exe = find_adb(adb_path or DEFAULT_ADB_PATH)
    if not exe and os.path.isfile(r"C:\adb\adb.exe"):
        exe = r"C:\adb\adb.exe"
    if not exe:
        raise RuntimeError(
            "ADB executable not found in PATH, standard SDK locations, or C:\\adb\\adb.exe."
        )
    return exe


def _run_adb_raw(
    args: List[str],
    adb_path: str = "",
    timeout: float = 20.0,
) -> subprocess.CompletedProcess[str]:
    exe = _resolve_adb(adb_path)
    creationflags = (
        getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
    )
    return subprocess.run(
        [exe, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        creationflags=creationflags,
    )


def _pick_serial(device_serial: str = "", adb_path: str = "") -> str:
    if device_serial.strip():
        return device_serial.strip()
    exe = _resolve_adb(adb_path)
    devs = list_devices(adb_path=exe, timeout=6.0)
    online = [d for d in devs if d.get("state") == "device"]
    if not online:
        raise RuntimeError(
            f"No online ADB device found (saw: {[d.get('serial') + ':' + d.get('state') for d in devs]})."
        )
    return online[0]["serial"]


def _dir_size_bytes(path: str) -> int:
    total = 0
    for dp, _dns, fns in os.walk(path):
        for fn in fns:
            try:
                total += os.path.getsize(os.path.join(dp, fn))
            except OSError:
                pass
    return total


# ---------------------------------------------------------------------------
# 1. Game Library & Inspection Tools (Pure File / Binary API)
# ---------------------------------------------------------------------------

@mcp.tool()
def list_games(
    library_dir: str = DEFAULT_LIBRARY_DIR,
    filter_engine: str = "",
    name_contains: str = "",
    limit: int = 100,
) -> str:
    """List and quickly classify all game directories inside a library folder.

    Uses direct filesystem & XP3 header detection (no UI/screenshots).
    """
    try:
        if not os.path.isdir(library_dir):
            raise FileNotFoundError(f"Library directory not found: {library_dir}")

        eng_filter = filter_engine.strip().lower()
        name_filter = name_contains.strip().lower()
        entries = sorted(os.listdir(library_dir))
        games: List[Dict[str, Any]] = []
        skipped_files = 0

        for name in entries:
            if name.startswith("."):
                continue
            full_path = os.path.join(library_dir, name)
            if not os.path.isdir(full_path):
                skipped_files += 1
                continue
            if name_filter and name_filter not in name.lower():
                continue

            info, _ = _capture_stdout(lambda p=full_path: detect_game(p))
            if eng_filter and info.engine.lower() != eng_filter:
                continue

            has_enc = any(x.is_encrypted for x in info.xp3_files)
            games.append(
                {
                    "name": info.name,
                    "path": info.root_dir,
                    "engine": info.engine,
                    "total_size_mb": round(info.total_size / (1024 * 1024), 2),
                    "xp3_count": len(info.xp3_files),
                    "has_encrypted_xp3": has_enc,
                    "recommended_mode": info.recommended_mode,
                    "critical_plugins": info.critical_plugins,
                    "warnings_count": len(info.warnings),
                }
            )
            if len(games) >= max(1, limit):
                break

        return _ok(
            {
                "library_dir": os.path.abspath(library_dir),
                "count": len(games),
                "skipped_non_dirs": skipped_files,
                "games": games,
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def analyze_game(
    game_dir: str,
    scan_encodings: bool = True,
    max_xp3_scripts: int = 120,
) -> str:
    """Deeply analyze a game directory: engine, XP3 encryption, plugins, fonts, encodings, and recommended build mode."""
    try:
        if scan_encodings:
            res, logs = _capture_stdout(lambda: _pipeline_analyze_game(game_dir))
            info = res.game_info
            return _ok(
                {
                    "game": {
                        "root_dir": info.root_dir,
                        "name": info.name,
                        "engine": info.engine,
                        "total_size_bytes": info.total_size,
                        "total_size_mb": round(info.total_size / (1024 * 1024), 2),
                        "recommended_mode": res.recommended_mode,
                        "suggested_package": res.suggested_package,
                        "encryption_summary": res.encryption_summary,
                        "has_encrypted_xp3": res.has_encrypted_xp3,
                        "primary_encoding": res.primary_encoding,
                        "detected_encodings": res.detected_encodings,
                        "xp3_files": [
                            {
                                "filename": x.filename,
                                "size_mb": round(x.size / (1024 * 1024), 2),
                                "total_files": x.total_files,
                                "encrypted_files": x.encrypted_files,
                                "is_encrypted": x.is_encrypted,
                                "protection": x.protection,
                                "custom_chunk": x.custom_chunk,
                                "error": x.error,
                            }
                            for x in info.xp3_files
                        ],
                        "fonts": info.fonts,
                        "icon_candidates": info.icon_candidates,
                        "detected_plugins": info.detected_plugins,
                        "critical_plugins": info.critical_plugins,
                        "backup_archives": info.backup_archives,
                        "warnings": res.all_warnings,
                    },
                    "logs": logs,
                }
            )
        else:
            info, logs = _capture_stdout(lambda: detect_game(game_dir))
            return _ok(
                {
                    "game": {
                        "root_dir": info.root_dir,
                        "name": info.name,
                        "engine": info.engine,
                        "total_size_bytes": info.total_size,
                        "total_size_mb": round(info.total_size / (1024 * 1024), 2),
                        "recommended_mode": recommend_output_mode(info),
                        "suggested_package": make_package_name(info.name),
                        "has_encrypted_xp3": any(x.is_encrypted for x in info.xp3_files),
                        "xp3_files": [
                            {
                                "filename": x.filename,
                                "size_mb": round(x.size / (1024 * 1024), 2),
                                "total_files": x.total_files,
                                "encrypted_files": x.encrypted_files,
                                "is_encrypted": x.is_encrypted,
                                "protection": x.protection,
                                "custom_chunk": x.custom_chunk,
                                "error": x.error,
                            }
                            for x in info.xp3_files
                        ],
                        "fonts": info.fonts,
                        "icon_candidates": info.icon_candidates,
                        "detected_plugins": info.detected_plugins,
                        "critical_plugins": info.critical_plugins,
                        "warnings": info.warnings,
                    },
                    "logs": logs,
                }
            )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def inspect_xp3_archive(
    xp3_path: str,
    list_entries: bool = False,
    entry_filter: str = "",
    limit: int = 200,
) -> str:
    """Inspect a single XP3 binary archive for file count, encryption, custom chunks, and optional entry listing."""
    try:
        if not os.path.isfile(xp3_path):
            raise FileNotFoundError(f"XP3 file not found: {xp3_path}")
        info = inspect_xp3(xp3_path, collect_entries=list_entries)
        entries = list(info.entries)
        if entry_filter.strip():
            needle = entry_filter.strip().lower()
            entries = [e for e in entries if needle in e.lower()]
        total_matched = len(entries)
        if limit > 0:
            entries = entries[:limit]
        return _ok(
            {
                "path": info.path,
                "filename": info.filename,
                "size_bytes": info.size,
                "size_mb": round(info.size / (1024 * 1024), 2),
                "total_files": info.total_files,
                "encrypted_files": info.encrypted_files,
                "is_encrypted": info.is_encrypted,
                "protection": info.protection,
                "custom_chunk": info.custom_chunk,
                "error": info.error,
                "matched_entries_count": total_matched if list_entries else 0,
                "entries": entries if list_entries else [],
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def scan_encodings(
    target_path: str,
    include_xp3: bool = True,
    max_xp3_scripts: int = 120,
) -> str:
    """Scan text script encodings in a game directory or a single XP3 archive."""
    try:
        if os.path.isfile(target_path) and target_path.lower().endswith(".xp3"):
            results = scan_xp3_encodings(target_path, max_files=max_xp3_scripts)
            counts: Dict[str, int] = {}
            for r in results:
                counts[r.encoding] = counts.get(r.encoding, 0) + 1
            return _ok(
                {
                    "target": os.path.abspath(target_path),
                    "scanned_files": len(results),
                    "encoding_counts": counts,
                    "samples": [r.to_dict() for r in results[:50]],
                }
            )
        if not os.path.isdir(target_path):
            raise FileNotFoundError(f"Target path not found: {target_path}")
        report = scan_directory_encodings(
            target_path, include_xp3=include_xp3, max_xp3_scripts=max_xp3_scripts
        )
        return _ok({"report": report.to_dict()})
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def convert_text_file(
    src_path: str,
    dst_path: str,
    target_encoding: str = "utf-8-sig",
    source_encoding: str = "",
) -> str:
    """Losslessly convert a text script file (.ks/.tjs/.txt/etc.) to the target encoding."""
    try:
        res = convert_text_file_lossless(
            src_path=src_path,
            dst_path=dst_path,
            target_encoding=target_encoding,
            source_encoding=source_encoding or None,
        )
        return _ok({"result": _json_safe(res)})
    except Exception as exc:
        return _err(exc)


# ---------------------------------------------------------------------------
# 2. Conversion, Packaging & APK Verification Tools (Pure Python API)
# ---------------------------------------------------------------------------

@mcp.tool()
def convert_game(
    game_dir: str,
    mode: str = "apk",
    output_path: str = "",
    app_name: str = "",
    package_name: str = "",
    abis: Optional[List[str]] = None,
    orientation: str = "sensorLandscape",
    control_preset: str = "standard",
    font_path: str = "",
    icon_path: str = "",
    template_apk: str = "",
    keystore_dir: str = "",
) -> str:
    """Convert a visual novel preview to an Android APK running Hiraku."""
    try:
        logs: List[str] = []
        config = ConversionConfig(
            game_dir=game_dir, output_mode=mode, output_path=output_path,
            app_name=app_name, package_name=package_name, abis=abis or ["arm64-v8a"],
            orientation=orientation, control_preset=control_preset, custom_font=font_path,
            icon_path=icon_path, template_apk=template_apk or DEFAULT_TEMPLATE,
            keystore_dir=keystore_dir or DEFAULT_KEYSTORE,
        )
        started = time.perf_counter()
        result = run_conversion(config, log_cb=lambda message, level: logs.append(f"[{level}] {message}"))
        return _ok({
            **_json_safe(result), "abis": config.abis, "orientation": orientation,
            "size_mb": round(result.size_bytes / (1024 * 1024), 2),
            "elapsed_seconds": round(time.perf_counter() - started, 2), "logs": logs,
        })
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def build_apk(
    game_dir: str,
    output_apk: str = "",
    app_name: str = "",
    package_name: str = "",
    icon_path: str = "",
    abis: Optional[List[str]] = None,
    font_path: str = "",
    orientation: str = "landscape",
    template_apk: str = "",
    keystore_dir: str = "",
) -> str:
    """Build a standalone v2-signed Hiraku APK from a visual novel directory."""
    return convert_game(
        game_dir, mode="apk", output_path=output_apk, app_name=app_name, package_name=package_name,
        abis=abis, orientation=orientation, font_path=font_path.strip(), icon_path=icon_path.strip(),
        template_apk=template_apk.strip(), keystore_dir=keystore_dir.strip(),
    )


@mcp.tool()
def verify_apk(apk_path: str) -> str:
    """Fast pure-Python APK structural check: ZIP integrity, APK v2 signature block, native ABIs, assets, and size."""
    try:
        if not os.path.isfile(apk_path):
            raise FileNotFoundError(f"APK not found: {apk_path}")

        size_bytes = os.path.getsize(apk_path)
        has_v2_sig = False
        # Check for APK Signing Block magic near end-of-central-directory / central dir
        with open(apk_path, "rb") as f:
            with zipfile.ZipFile(f, "r") as zf:
                names = zf.namelist()
                abis = sorted(
                    {
                        n.split("/")[1]
                        for n in names
                        if n.startswith("lib/") and len(n.split("/")) >= 3
                    }
                )
                assets = [n for n in names if n.startswith("assets/")]
                xp3_assets = [n for n in assets if n.lower().endswith(".xp3")]
                has_manifest = "AndroidManifest.xml" in names
                has_dex = any(n.startswith("classes") and n.endswith(".dex") for n in names)
                has_arsc = "resources.arsc" in names
                has_v1_sig = any(
                    n.startswith("META-INF/") and n.endswith((".RSA", ".DSA", ".EC"))
                    for n in names
                )
                # Locate central directory offset to inspect APK Sig Block right before it
                cd_offset = zf.start_dir
                if cd_offset >= 16:
                    f.seek(cd_offset - 16)
                    has_v2_sig = f.read(16) == APK_SIG_BLOCK_MAGIC

        return _ok(
            {
                "apk_path": os.path.abspath(apk_path),
                "size_bytes": size_bytes,
                "size_mb": round(size_bytes / (1024 * 1024), 2),
                "entry_count": len(names),
                "abis": abis,
                "has_manifest": has_manifest,
                "has_dex": has_dex,
                "has_arsc": has_arsc,
                "has_v1_signature": has_v1_sig,
                "has_v2_signature": has_v2_sig,
                "xp3_assets": xp3_assets,
                "hiraku": "assets/main.hdp" in names and "lib/arm64-v8a/libhiraku_app.so" in names,
                "assets_count": len(assets),
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def sign_apk(apk_path: str, keystore_dir: str = "") -> str:
    """Sign an APK in-place using APK Signature Scheme v2."""
    try:
        if not os.path.isfile(apk_path):
            raise FileNotFoundError(f"APK not found: {apk_path}")
        ks = keystore_dir.strip() or DEFAULT_KEYSTORE
        _, logs = _capture_stdout(lambda: sign_apk_v2(apk_path, ks))
        return _ok(
            {
                "apk_path": os.path.abspath(apk_path),
                "keystore_dir": os.path.abspath(ks),
                "signed_v2": True,
                "logs": logs,
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def list_outputs(output_dir: str = "") -> str:
    """List built APKs, exported KRKR directories, and available template APKs."""
    try:
        out_root = output_dir.strip() or DEFAULT_OUTPUT_DIR
        apks: List[Dict[str, Any]] = []
        krkr_dirs: List[Dict[str, Any]] = []
        if os.path.isdir(out_root):
            for name in sorted(os.listdir(out_root)):
                full = os.path.join(out_root, name)
                if os.path.isfile(full) and name.lower().endswith(".apk"):
                    apks.append(
                        {
                            "name": name,
                            "path": os.path.abspath(full),
                            "size_mb": round(os.path.getsize(full) / (1024 * 1024), 2),
                        }
                    )
                elif os.path.isdir(full):
                    krkr_dirs.append(
                        {
                            "name": name,
                            "path": os.path.abspath(full),
                            "size_mb": round(_dir_size_bytes(full) / (1024 * 1024), 2),
                        }
                    )

        tpl_dir = BASE_DIR / "templates"
        templates: List[Dict[str, Any]] = []
        if tpl_dir.is_dir():
            for p in sorted(tpl_dir.glob("*.apk")):
                templates.append(
                    {
                        "name": p.name,
                        "path": str(p.resolve()),
                        "size_mb": round(p.stat().st_size / (1024 * 1024), 2),
                    }
                )

        return _ok(
            {
                "output_dir": os.path.abspath(out_root),
                "apks": apks,
                "krkr_packages": krkr_dirs,
                "templates": templates,
            }
        )
    except Exception as exc:
        return _err(exc)


# ---------------------------------------------------------------------------
# 3. Android Device & App Lifecycle Tools (Pure ADB CLI — Zero Screen OCR)
# ---------------------------------------------------------------------------

@mcp.tool()
def adb_devices(adb_path: str = "") -> str:
    """List and probe all connected Android devices with hardware specs and recommended build profiles."""
    try:
        exe = _resolve_adb(adb_path)
        raw_list = list_devices(adb_path=exe, timeout=6.0)
        probed: List[Dict[str, Any]] = []
        for dev, prof in probe_all_devices(adb_path=exe, timeout=8.0):
            probed.append(
                {
                    "device": dev.to_dict(),
                    "display_name": dev.display_name,
                    "resolution": dev.resolution_str,
                    "recommended_profile": prof.to_dict(),
                }
            )
        return _ok(
            {
                "adb_path": exe,
                "raw_devices": raw_list,
                "probed_devices": probed,
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def adb_connect(address: str, adb_path: str = "") -> str:
    """Connect to a wireless ADB device (e.g. '192.168.3.24:42765')."""
    try:
        proc = _run_adb_raw(["connect", address.strip()], adb_path=adb_path, timeout=10.0)
        out = (proc.stdout + "\n" + proc.stderr).strip()
        connected = proc.returncode == 0 and ("connected to" in out.lower() or "already connected" in out.lower())
        return _ok(
            {
                "address": address.strip(),
                "connected": connected,
                "output": out,
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def adb_install_and_launch(
    apk_path: str,
    package_name: str,
    device_serial: str = "",
    activity: str = DEFAULT_KRKR_ACTIVITY,
    adb_path: str = "",
    external_game_dir: str = "",
) -> str:
    """Install via ADB, optionally push an XP3 directory, launch, and check startup errors."""
    try:
        exe = _resolve_adb(adb_path)
        logs: List[str] = []
        res = deploy_apk_to_device(
            apk_path=apk_path,
            package_name=package_name,
            device_serial=device_serial.strip() or None,
            activity=activity,
            adb_path=exe,
            log_cb=lambda msg, lvl: logs.append(f"[{lvl}] {msg}"),
            external_game_dir=external_game_dir,
        )
        log_tail = getattr(res, "log_tail", "") or ""
        stages = {
            "install_ok": bool(getattr(res, "installed", False)),
            "launch_ok": bool(getattr(res, "launched", False)),
            "engine_started": any(
                m in log_tail
                for m in (
                    "Kirikiri SDL2", "EasyRPG", "SDL_main", "nativeRunMain",
                    "Startup script", "hiraku_engine:", "startup script: hdp://main.hdp/",
                )
            ),
            "asset_loaded": any(
                m in log_tail
                for m in ("data.xp3", "apk://game.zip", "Rebuilding Auto Path Table", "Selected project directory", "hdp://main.hdp/")
            ),
            "crash_detected": bool(getattr(res, "crash_detected", False)),
        }
        return _ok({"deploy": _json_safe(res), "stages": stages, "logs": logs})
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def adb_app_control(
    action: str,
    package_name: str = "",
    device_serial: str = "",
    activity: str = DEFAULT_KRKR_ACTIVITY,
    package_filter: str = "galaapk",
    adb_path: str = "",
) -> str:
    """Fast pure-CLI Android app lifecycle control via am/pm/pidof/dumpsys (no screenshots).

    action:
      - 'start': launch package_name/activity via `am start`
      - 'stop': force-stop package_name via `am force-stop`
      - 'clear': clear app data via `pm clear`
      - 'uninstall': uninstall package_name via `adb uninstall`
      - 'status': check PID, top resumed activity, and installed package version
      - 'list_installed': list installed packages matching `package_filter`
    """
    try:
        act = action.strip().lower()
        serial = _pick_serial(device_serial, adb_path=adb_path)
        prefix = ["-s", serial]

        if act == "list_installed":
            proc = _run_adb_raw([*prefix, "shell", "pm", "list", "packages"], adb_path=adb_path, timeout=12.0)
            pkgs = [
                line.split(":", 1)[1].strip()
                for line in proc.stdout.splitlines()
                if line.startswith("package:")
            ]
            needle = package_filter.strip().lower()
            if needle:
                pkgs = [p for p in pkgs if needle in p.lower()]
            return _ok({"device_serial": serial, "count": len(pkgs), "packages": sorted(pkgs)})

        if not package_name.strip():
            raise ValueError(f"package_name is required for action='{act}'")
        pkg = package_name.strip()

        if act == "start":
            comp = f"{pkg}/{activity}"
            proc = _run_adb_raw([*prefix, "shell", "am", "start", "-n", comp], adb_path=adb_path, timeout=15.0)
            out = (proc.stdout + "\n" + proc.stderr).strip()
            ok = proc.returncode == 0 and "Error:" not in out and "Exception" not in out
            return json.dumps(
                {
                    "ok": ok,
                    "stage": "start",
                    "reason": "" if ok else out,
                    "device_serial": serial,
                    "action": "start",
                    "component": comp,
                    "returncode": proc.returncode,
                    "stdout": proc.stdout.strip(),
                    "stderr": proc.stderr.strip(),
                },
                ensure_ascii=False,
                indent=2,
            )
        if act == "stop":
            proc = _run_adb_raw([*prefix, "shell", "am", "force-stop", pkg], adb_path=adb_path, timeout=10.0)
            ok = proc.returncode == 0
            return json.dumps(
                {
                    "ok": ok,
                    "stage": "stop",
                    "reason": "" if ok else (proc.stdout + "\n" + proc.stderr).strip(),
                    "device_serial": serial,
                    "action": "stop",
                    "package_name": pkg,
                    "returncode": proc.returncode,
                },
                ensure_ascii=False,
                indent=2,
            )
        if act == "clear":
            proc = _run_adb_raw([*prefix, "shell", "pm", "clear", pkg], adb_path=adb_path, timeout=15.0)
            out = (proc.stdout + "\n" + proc.stderr).strip()
            ok = proc.returncode == 0 and "Success" in out
            return json.dumps(
                {
                    "ok": ok,
                    "stage": "clear",
                    "reason": "" if ok else out,
                    "device_serial": serial,
                    "action": "clear",
                    "package_name": pkg,
                    "returncode": proc.returncode,
                    "output": out,
                },
                ensure_ascii=False,
                indent=2,
            )
        if act == "uninstall":
            proc = _run_adb_raw([*prefix, "uninstall", pkg], adb_path=adb_path, timeout=30.0)
            out = (proc.stdout + "\n" + proc.stderr).strip()
            ok = proc.returncode == 0 and "Failure" not in out
            return json.dumps(
                {
                    "ok": ok,
                    "stage": "uninstall",
                    "reason": "" if ok else out,
                    "device_serial": serial,
                    "action": "uninstall",
                    "package_name": pkg,
                    "returncode": proc.returncode,
                    "output": out,
                },
                ensure_ascii=False,
                indent=2,
            )
        if act == "status":
            # Single shell call for low latency
            shell_cmd = (
                f'echo "PID=$(pidof {pkg} 2>/dev/null)"; '
                f'echo "VER=$(dumpsys package {pkg} 2>/dev/null | grep -E "versionCode|versionName" | head -n 2 | tr "\\n" " ")"; '
                f'echo "TOP=$(dumpsys activity activities 2>/dev/null | grep -E "mResumedActivity|topResumedActivity" | head -n 2 | tr "\\n" " ")"'
            )
            proc = _run_adb_raw([*prefix, "shell", shell_cmd], adb_path=adb_path, timeout=12.0)
            kv: Dict[str, str] = {}
            for line in proc.stdout.splitlines():
                if "=" in line:
                    k, v = line.split("=", 1)
                    kv[k.strip()] = v.strip()
            pid = kv.get("PID", "")
            top = kv.get("TOP", "")
            return _ok(
                {
                    "device_serial": serial,
                    "package_name": pkg,
                    "running": bool(pid),
                    "pid": pid,
                    "in_foreground": pkg in top,
                    "top_activity": top,
                    "version_info": kv.get("VER", ""),
                }
            )
        raise ValueError(
            f"Unsupported action '{action}'. Use one of: start, stop, clear, uninstall, status, list_installed."
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def adb_logcat(
    device_serial: str = "",
    lines: int = 120,
    filter_spec: str = "",
    grep: str = "",
    clear: bool = False,
    package_name: str = "",
    pid: str = "",
    adb_path: str = "",
) -> str:
    """Fast non-blocking logcat reader/clearer with optional package_name/PID filtering and log cursors."""
    try:
        serial = _pick_serial(device_serial, adb_path=adb_path)
        prefix = ["-s", serial]
        if clear:
            proc = _run_adb_raw([*prefix, "logcat", "-c"], adb_path=adb_path, timeout=8.0)
            return _ok({"device_serial": serial, "cleared": proc.returncode == 0})

        resolved_pid = pid.strip()
        if not resolved_pid and package_name.strip():
            pid_proc = _run_adb_raw([*prefix, "shell", "pidof", package_name.strip()], adb_path=adb_path, timeout=6.0)
            tokens = (pid_proc.stdout or "").strip().split()
            if tokens:
                resolved_pid = tokens[0]

        time_proc = _run_adb_raw([*prefix, "shell", "date", "+%m-%d %H:%M:%S"], adb_path=adb_path, timeout=5.0)
        device_time = (time_proc.stdout or "").strip()

        cmd = [*prefix, "logcat", "-d"]
        if resolved_pid:
            cmd.append(f"--pid={resolved_pid}")
        cmd.extend(["-t", str(max(1, min(lines, 2000)))])
        if filter_spec.strip():
            cmd.extend(["-s", *filter_spec.strip().split()])
        proc = _run_adb_raw(cmd, adb_path=adb_path, timeout=12.0)
        log_lines = proc.stdout.splitlines()
        if grep.strip():
            pat = re.compile(grep.strip(), re.IGNORECASE)
            log_lines = [l for l in log_lines if pat.search(l)]
        tail = log_lines[-500:]
        ts_pat = re.compile(r"^(\d{2}-\d{2}\s+\d{2}:\d{2}:\d{2}\.\d{3})")
        start_cursor = ""
        end_cursor = ""
        for ln in tail:
            m = ts_pat.match(ln)
            if m:
                if not start_cursor:
                    start_cursor = m.group(1)
                end_cursor = m.group(1)
        return _ok(
            {
                "device_serial": serial,
                "device_time": device_time,
                "pid": resolved_pid,
                "package_name": package_name.strip(),
                "start_cursor": start_cursor,
                "end_cursor": end_cursor,
                "line_count": len(tail),
                "log": "\n".join(tail),
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def adb_transfer_file(
    action: str,
    local_path: str,
    remote_path: str,
    device_serial: str = "",
    adb_path: str = "",
) -> str:
    """Push or pull files/folders over ADB (`action`: 'push' or 'pull')."""
    try:
        act = action.strip().lower()
        serial = _pick_serial(device_serial, adb_path=adb_path)
        prefix = ["-s", serial]
        if act == "push":
            if not os.path.exists(local_path):
                raise FileNotFoundError(f"Local path not found: {local_path}")
            proc = _run_adb_raw([*prefix, "push", local_path, remote_path], adb_path=adb_path, timeout=300.0)
        elif act == "pull":
            os.makedirs(os.path.dirname(os.path.abspath(local_path)), exist_ok=True)
            proc = _run_adb_raw([*prefix, "pull", remote_path, local_path], adb_path=adb_path, timeout=300.0)
        else:
            raise ValueError("action must be 'push' or 'pull'")
        out = (proc.stdout + "\n" + proc.stderr).strip()
        ok = proc.returncode == 0
        return json.dumps(
            {
                "ok": ok,
                "stage": act,
                "reason": "" if ok else out,
                "device_serial": serial,
                "action": act,
                "local_path": os.path.abspath(local_path),
                "remote_path": remote_path,
                "returncode": proc.returncode,
                "output": out,
            },
            ensure_ascii=False,
            indent=2,
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def adb_read_device_file(
    remote_path: str,
    package_name: str = "",
    device_serial: str = "",
    max_bytes: int = 32768,
    adb_path: str = "",
) -> str:
    """Read a text/JSON log file directly from the Android device (supports `run-as <package_name>` for app-private files)."""
    try:
        serial = _pick_serial(device_serial, adb_path=adb_path)
        prefix = ["-s", serial, "shell"]
        if package_name.strip():
            cmd = [*prefix, "run-as", package_name.strip(), "cat", remote_path]
        else:
            cmd = [*prefix, "cat", remote_path]
        proc = _run_adb_raw(cmd, adb_path=adb_path, timeout=10.0)
        content = proc.stdout or ""
        truncated = len(content) > max_bytes
        if truncated:
            content = content[-max_bytes:]
        return _ok(
            {
                "device_serial": serial,
                "package_name": package_name.strip(),
                "remote_path": remote_path,
                "returncode": proc.returncode,
                "truncated": truncated,
                "content": content,
                "stderr": proc.stderr.strip(),
            }
        )
    except Exception as exc:
        return _err(exc)


# ---------------------------------------------------------------------------
# 4. Crash Reports & Diagnostics Tools (Direct SQLite + HTTP API)
# ---------------------------------------------------------------------------

@mcp.tool()
def crash_reports_list(limit: int = 30, storage_dir: str = "") -> str:
    """List stored crash/error diagnostic reports directly from the SQLite database."""
    try:
        store = CrashReportStore(storage_dir=storage_dir.strip() or None)
        reports = store.list_reports(limit=max(1, min(limit, 200)))
        total = store.count_reports()
        return _ok(
            {
                "storage_dir": store.storage_dir,
                "total_count": total,
                "returned_count": len(reports),
                "reports": reports,
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def crash_report_get(report_id: str, storage_dir: str = "") -> str:
    """Fetch the full JSON payload of a specific crash report by report_id."""
    try:
        store = CrashReportStore(storage_dir=storage_dir.strip() or None)
        report = store.get_report(report_id.strip())
        if report is None:
            raise FileNotFoundError(f"Crash report not found: {report_id}")
        return _ok({"report": report})
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def crash_server_control(
    action: str = "status",
    host: str = "127.0.0.1",
    port: int = 18765,
    storage_dir: str = "",
) -> str:
    """Manage or query the local HTTP Crash Report Server (`action`: 'status' | 'start' | 'stop' | 'health')."""
    try:
        act = action.strip().lower()
        if act == "start":
            sdir = storage_dir.strip() or None
            url = _crash_controller.start(host=host, port=port, storage_dir=sdir)
            return _ok({"running": _crash_controller.is_running, "url": url, "storage_dir": sdir or default_storage_dir()})
        if act == "stop":
            _crash_controller.stop()
            return _ok({"running": False})
        if act == "health":
            url = f"http://{host}:{port}/health"
            try:
                with urllib.request.urlopen(url, timeout=3.0) as resp:
                    body = resp.read().decode("utf-8", errors="replace")
                return _ok({"reachable": True, "url": url, "response": json.loads(body)})
            except Exception as e:
                return _ok({"reachable": False, "url": url, "detail": str(e)})
        if act == "status":
            return _ok(
                {
                    "in_process_running": _crash_controller.is_running,
                    "base_url": _crash_controller.base_url,
                    "storage_dir": getattr(_crash_controller, "storage_dir", None) or default_storage_dir(),
                }
            )
        raise ValueError("action must be one of: status, start, stop, health")
    except Exception as exc:
        return _err(exc)


# ---------------------------------------------------------------------------
# 5. Project Dev, Test & Environment Status Tools (Pure API)
# ---------------------------------------------------------------------------

@mcp.tool()
def run_project_tests(pattern: str = "", verbose: bool = False) -> str:
    """Run the Galaapk pytest/unittest test suite and return structured results."""
    try:
        tests_dir = str(BASE_DIR / "tests")
        cmd = [sys.executable, "-m", "pytest", tests_dir]
        if pattern.strip():
            cmd.extend(["-k", pattern.strip()])
        cmd.append("-v" if verbose else "-q")

        t0 = time.perf_counter()
        creationflags = (
            getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        )
        proc = subprocess.run(
            cmd,
            cwd=str(BASE_DIR),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120.0,
            creationflags=creationflags,
        )
        # Fallback to unittest if pytest is not installed
        if proc.returncode != 0 and "No module named pytest" in proc.stderr:
            u_cmd = [sys.executable, "-m", "unittest", "discover", "-s", tests_dir]
            if verbose:
                u_cmd.append("-v")
            proc = subprocess.run(
                u_cmd,
                cwd=str(BASE_DIR),
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=120.0,
                creationflags=creationflags,
            )

        elapsed = round(time.perf_counter() - t0, 2)
        return _ok(
            {
                "passed": proc.returncode == 0,
                "returncode": proc.returncode,
                "elapsed_seconds": elapsed,
                "stdout": proc.stdout[-6000:],
                "stderr": proc.stderr[-2000:],
            }
        )
    except Exception as exc:
        return _err(exc)


@mcp.tool()
def project_status() -> str:
    """Return an instant snapshot of the Galaapk environment, templates, keystore, ADB, and crash reports."""
    try:
        adb_exe = find_adb(DEFAULT_ADB_PATH)
        if not adb_exe and os.path.isfile(r"C:\adb\adb.exe"):
            adb_exe = r"C:\adb\adb.exe"

        tpl_dir = BASE_DIR / "templates"
        templates = [p.name for p in sorted(tpl_dir.glob("*.apk"))] if tpl_dir.is_dir() else []
        plugin_dir = tpl_dir / "plugins" / "arm64-v8a"
        native_plugins = (
            [p.name for p in sorted(plugin_dir.glob("*.so"))]
            if plugin_dir.is_dir()
            else []
        )
        ks_exists = (Path(DEFAULT_KEYSTORE) / "galaapk_release.key.pem").is_file()
        store = CrashReportStore()
        out_dir = Path(DEFAULT_OUTPUT_DIR)
        apk_count = len(list(out_dir.glob("*.apk"))) if out_dir.is_dir() else 0

        return _ok(
            {
                "base_dir": str(BASE_DIR),
                "python": sys.version.split()[0],
                "adb_path": adb_exe or "",
                "adb_available": bool(adb_exe),
                "default_library_dir": DEFAULT_LIBRARY_DIR,
                "default_template": DEFAULT_TEMPLATE,
                "templates": templates,
                "native_arm64_plugins": native_plugins,
                "keystore_ready": ks_exists,
                "built_apks_count": apk_count,
                "crash_reports_count": store.count_reports(),
                "crash_server_in_process": _crash_controller.is_running,
            }
        )
    except Exception as exc:
        return _err(exc)


def main() -> None:
    mcp.run(transport="stdio")


if __name__ == "__main__":
    main()
