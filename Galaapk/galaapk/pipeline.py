"""Hiraku APK conversion and Android deployment for Galaapk."""
from __future__ import annotations

import contextlib
import errno
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.request
import zipfile
from dataclasses import dataclass, field, replace
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

from .builder import make_package_name
from .crash_server import CrashReportServer
from .detector import APK_SIZE_WARNING_BYTES, GameInfo, detect_game, engine_import_hint
from .device_probe import (
    DeviceInfo,
    RecommendedProfile,
    find_adb,
    probe_all_devices,
)
from .easyrpg_apk import EASYRPG_ACTIVITY, EASYRPG_METADATA
from .encoding_tools import EncodingScanReport, scan_directory_encodings
from .errors import (
    PorterError,
    build_diagnostic_report,
    save_diagnostic_report,
    upload_error_report,
    wrap_exception,
)
from .external_data_builder import deploy_external_data_via_adb
from .external_activity import BASE_ACTIVITY, EXTERNAL_ACTIVITY, EXTERNAL_MANIFEST
from .hiraku_apk import ACTIVITY as HIRAKU_ACTIVITY, APK_METADATA as HIRAKU_METADATA, build_hiraku_apk, pack_hdp
from .hxv4_analyzer import LargeGameCompatibilityPlan, analyze_hxv4_game
from .xp3_decrypt import decrypt_xp3_to_plain, probe_xp3_encryption
from .ir.frontends.kag_frontend import parse_kag_directory, parse_kag_xp3
from .ir.frontends.artemis_frontend import parse_artemis
from .ir.frontends.softpal_frontend import parse_softpal
from .ir.ai_rule_engine import apply_rules_to_project
from .ir.frontends.nscripter_frontend import parse_nscripter
from .ir.backends.hiraku_backend import HIRAKU_RELEASE_TAG, emit_hiraku_assets
from .ir.schema import IRProject, Opcode

# Resolve runtime base directory (supports both source checkout and PyInstaller bundle)
if getattr(sys, "frozen", False) and hasattr(sys, "_MEIPASS"):
    _BUNDLE_DIR = Path(getattr(sys, "_MEIPASS"))
    _EXE_DIR = Path(sys.executable).resolve().parent
    BASE_DIR = _BUNDLE_DIR
    KEYSTORE_BASE = _BUNDLE_DIR if (_BUNDLE_DIR / "keystore").exists() else _EXE_DIR
else:
    _BUNDLE_DIR = Path(__file__).resolve().parent.parent
    _EXE_DIR = _BUNDLE_DIR
    BASE_DIR = _BUNDLE_DIR
    KEYSTORE_BASE = BASE_DIR


def _resolve_runtime_file(rel_path: str) -> str:
    """Prefer an adjacent override file next to the exe if present, else fall back to bundled asset."""
    exe_candidate = _EXE_DIR / rel_path
    if exe_candidate.is_file():
        return str(exe_candidate)
    return str(_BUNDLE_DIR / rel_path)


DEFAULT_TEMPLATE = _resolve_runtime_file("templates/hiraku.apk")
DEFAULT_KEYSTORE = str(KEYSTORE_BASE / "keystore")
WORKSPACE_DIR = Path(sys.executable).resolve().parent if getattr(sys, "frozen", False) else BASE_DIR
DEFAULT_OUTPUT_DIR = str(WORKSPACE_DIR / "output")
IR_RULES_PATH = str(WORKSPACE_DIR / "rules" / "custom_rules.json")
DEFAULT_CRASH_SERVER_URL = "http://127.0.0.1:18765"
DEFAULT_KRKR_ACTIVITY = BASE_ACTIVITY
OUTPUT_MODES = ("apk",)
OUTPUT_SUFFIXES = {"apk": ".apk"}
OUTPUT_MODE_ENGINES = {"apk": ("KiriKiri", "NScripter", "Artemis", "Softpal")}

LogCallback = Optional[Callable[[str, str], None]]  # (message, level)
ProgressCallback = Optional[Callable[[int, str], None]]  # (percent 0..100, status_text)


# ---------------------------------------------------------------------------
# Data models
# ---------------------------------------------------------------------------

@dataclass
class ErrorDiagnostic:
    """Normalized never-crash diagnostic object displayed in GUI & uploaded."""
    code: str
    title: str
    reason: str
    suggestion: str
    traceback_text: str = ""
    details: Dict[str, Any] = field(default_factory=dict)
    timestamp: str = field(default_factory=lambda: datetime.now(timezone.utc).isoformat())

    def to_report_dict(self, context: Optional[Dict[str, Any]] = None, log_tail: str = "") -> Dict[str, Any]:
        err = PorterError(
            code=self.code,
            title=self.title,
            reason=self.reason,
            suggestion=self.suggestion,
            details=self.details,
        )
        log_lines = [line for line in log_tail.splitlines() if line.strip()] if log_tail else []
        report = build_diagnostic_report(
            error=err,
            log_lines=log_lines,
            extra=context or {},
            source="pc_porter",
        )
        if self.traceback_text and not report.get("traceback"):
            report["traceback"] = self.traceback_text
        return report


@dataclass
class AnalysisResult:
    """Comprehensive game analysis result for the GUI."""
    game_info: GameInfo
    encoding_report: Optional[EncodingScanReport] = None
    detected_encodings: Dict[str, int] = field(default_factory=dict)
    primary_encoding: str = "Unknown"
    encoding_warnings: List[str] = field(default_factory=list)
    encryption_summary: str = "未检测到 XP3"
    has_encrypted_xp3: bool = False
    recommended_mode: str = "apk"
    suggested_package: str = ""
    all_warnings: List[str] = field(default_factory=list)
    large_game_plan: Optional[LargeGameCompatibilityPlan] = None


@dataclass
class DeviceSummary:
    """Normalized connected Android device info + recommended profile."""
    serial: str
    model: str = "Unknown"
    android_version: str = "Unknown"
    api_level: int = 0
    abis: List[str] = field(default_factory=list)
    resolution: str = "Unknown"
    ram_mb: int = 0
    recommended_abis: List[str] = field(default_factory=lambda: ["arm64-v8a"])
    recommended_orientation: str = "sensorLandscape"
    recommended_notes: List[str] = field(default_factory=list)
    raw_device: Optional[DeviceInfo] = None
    raw_profile: Optional[RecommendedProfile] = None

    @property
    def display_label(self) -> str:
        abi_str = ",".join(self.abis) if self.abis else "unknown ABI"
        return f"{self.model} ({self.serial}) | Android {self.android_version} (API {self.api_level}) | {abi_str}"


@dataclass
class ConversionConfig:
    """User-editable conversion configuration."""
    game_dir: str
    output_mode: str = "apk"
    output_path: str = ""
    app_name: str = ""
    package_name: str = ""
    icon_path: str = ""
    abis: List[str] = field(default_factory=lambda: ["arm64-v8a"])
    orientation: str = "sensorLandscape"  # "sensorLandscape" | "auto"
    custom_font: str = ""
    control_preset: str = "standard"  # "standard" | "rpg_slg"
    lossless_quality: bool = True
    crash_server_url: str = DEFAULT_CRASH_SERVER_URL
    template_apk: str = DEFAULT_TEMPLATE
    keystore_dir: str = DEFAULT_KEYSTORE
    device_serial: str = ""
    script_encoding: str = ""


@dataclass
class ConversionResult:
    """Result of a completed APK build or KRKR package export."""
    mode: str
    output_path: str
    package_name: str
    app_name: str
    size_bytes: int
    notes: List[str] = field(default_factory=list)
    external_game_dir: str = ""


@dataclass
class DeployResult:
    """Result of one-click ADB install & launch."""
    device_serial: str
    package_name: str
    activity: str
    installed: bool
    launched: bool
    crash_detected: bool = False
    crash_report: Optional[Dict[str, Any]] = None
    log_tail: str = ""


# ---------------------------------------------------------------------------
# Error classification, upload, and local export
# ---------------------------------------------------------------------------

def classify_exception(exc: BaseException, default_code: str = "E4000") -> ErrorDiagnostic:
    """Convert any exception (including PorterError) into a structured ErrorDiagnostic."""
    tb_text = "".join(traceback.format_exception(type(exc), exc, exc.__traceback__))

    if isinstance(exc, OSError) and exc.errno == errno.ENOSPC:
        exc = PorterError(code="E3004", title="输出磁盘空间不足", reason=str(exc))
    if isinstance(exc, PorterError):
        return ErrorDiagnostic(
            code=exc.code,
            title=exc.title,
            reason=exc.reason,
            suggestion=exc.suggestion,
            traceback_text=tb_text,
            details=dict(exc.details or {}),
        )

    msg = str(exc) or exc.__class__.__name__
    lower = msg.lower()

    if isinstance(exc, UnicodeDecodeError):
        pe = PorterError(
            code="E3004", title="脚本解码失败", reason=msg,
            suggestion="改用自动检测或提供与源脚本匹配的编码。",
        )
    elif isinstance(exc, FileNotFoundError):
        pe = PorterError(
            code="E1001",
            title="文件或目录不存在",
            reason=msg,
            suggestion="请检查游戏目录、模板 APK、自定义图标或字体路径是否存在且可读。",
        )
    elif "encrypted" in lower or "加密" in msg:
        pe = PorterError(
            code="E2001",
            title="检测到加密的 XP3 归档",
            reason=msg,
            suggestion="请提供已解包的 KAG 脚本目录或可读取的 XP3。",
        )
    elif "unsupported engine" in lower or "不支持的引擎" in msg:
        pe = PorterError(
            code="E1002",
            title="当前源引擎暂未接入 Hiraku APK",
            reason=msg,
            suggestion="请查看源引擎识别结果和兼容性提示。",
        )
    elif "data.xp3" in lower:
        pe = PorterError(
            code="E1003",
            title="未找到主归档 data.xp3",
            reason=msg,
            suggestion="请选择包含 data.xp3 或散装 KAG 脚本的目录。",
        )
    elif "adb" in lower:
        pe = PorterError(
            code="E5001",
            title="ADB 设备通信失败",
            reason=msg,
            suggestion="请确认手机已开启 USB 调试或无线调试，已授权本机，且 `adb devices` 能看到在线设备。",
        )
    elif isinstance(exc, PermissionError):
        pe = PorterError(
            code="E4002",
            title="文件权限不足或文件被占用",
            reason=msg,
            suggestion="请关闭正在占用目标 APK 或目录的程序，或选择其他输出目录后重试。",
        )
    else:
        pe = wrap_exception(exc, default_code=default_code)

    return ErrorDiagnostic(
        code=pe.code,
        title=pe.title,
        reason=pe.reason,
        suggestion=pe.suggestion,
        traceback_text=tb_text,
        details=dict(pe.details or {}),
    )


def upload_diagnostic_report(
    server_url: str,
    report: Dict[str, Any],
    timeout: float = 8.0,
) -> Tuple[bool, str, Optional[str]]:
    """Upload a diagnostic report dict to the Crash Report Server."""
    res = upload_error_report(server_url, report, timeout=timeout)
    ok = bool(res.get("ok", False))
    rid = res.get("report_id")
    if ok:
        msg = f"已上传至服务端 (ID: {rid or 'ok'})"
    else:
        msg = str(res.get("error") or res.get("message") or "上传失败")
    return ok, msg, str(rid) if rid else None


def export_diagnostic_report(report: Dict[str, Any], dest_path: str) -> str:
    """Write diagnostic report JSON to disk using galaapk.errors."""
    return save_diagnostic_report(report, dest_path)


# ---------------------------------------------------------------------------
# Game analysis (detector + encoding_tools)
# ---------------------------------------------------------------------------

def recommend_output_mode(info: GameInfo) -> str:
    return "apk" if info.engine in OUTPUT_MODE_ENGINES["apk"] else "unsupported"


def default_output_path(app_name: str, mode: str) -> str:
    safe_name = re.sub(r'[\\/:*?"<>|\x00-\x1f]', "_", app_name).strip(" .") or "Galgame"
    if re.fullmatch(r"(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])", safe_name.split(".")[0], re.I):
        safe_name = "_" + safe_name
    return os.path.join(DEFAULT_OUTPUT_DIR, safe_name + OUTPUT_SUFFIXES[mode])


def _guard_output_path(path: str, game_dir: str, *, directory: bool = False) -> None:
    target = Path(path).resolve()
    for root in (Path(game_dir).resolve(), Path(r"F:\gal").resolve()):
        if target.is_relative_to(root) or (directory and root.is_relative_to(target)):
            raise PorterError(
                code="E4002", title="输出路径与只读游戏目录重叠",
                reason=str(target), suggestion="请选择游戏素材库之外的独立输出位置。",
            )
    if not directory and target.is_file() and target.stat().st_nlink > 1:
        raise PorterError(
            code="E4002", title="输出文件为硬链接",
            reason=str(target), suggestion="请选择一个新文件作为输出。",
        )
    if directory and target.is_dir():
        for folder, dirs, files in os.walk(target):
            for name in (*dirs, *files):
                entry = Path(folder, name)
                if entry.is_symlink() or entry.is_junction() or (entry.is_file() and entry.stat().st_nlink > 1):
                    raise PorterError(
                        code="E4002", title="输出目录包含链接", reason=str(entry),
                        suggestion="请使用独立输出目录。",
                    )


def resolve_game_directory(source: str) -> str:
    path = Path(source)
    return str(path.resolve().parent) if path.is_file() else source


def analyze_game(game_dir: str, progress_cb: ProgressCallback = None) -> AnalysisResult:
    """Analyze a game directory and produce engine, XP3, encoding, and compatibility info."""
    game_dir = resolve_game_directory(game_dir)
    if progress_cb:
        progress_cb(15, "正在扫描游戏目录与引擎特征...")
    info = detect_game(game_dir)
    game_dir = info.root_dir

    if progress_cb:
        progress_cb(55, "正在检测文本编码与 XP3 脚本状态...")
    enc_report: Optional[EncodingScanReport] = None
    enc_counts: Dict[str, int] = {}
    primary_enc = "Unknown"
    enc_warnings: List[str] = []
    if info.engine not in ("Game Collection", "Archive Only"):
        try:
            enc_report = scan_directory_encodings(game_dir, include_xp3=True, max_xp3_scripts=120)
            enc_counts = dict(enc_report.encoding_counts)
            primary_enc = enc_report.primary_encoding or "Unknown"
            enc_warnings = list(enc_report.mismatches)
        except Exception as exc:
            enc_warnings.append(f"编码扫描跳过: {exc}")

    has_enc = any(x.is_encrypted for x in info.xp3_files)
    if info.xp3_files:
        total_xp3 = len(info.xp3_files)
        enc_xp3 = sum(1 for x in info.xp3_files if x.is_encrypted)
        if enc_xp3 == 0:
            enc_summary = f"无加密 ({total_xp3} 个 XP3 归档，可供脚本解析)"
        else:
            enc_summary = f"检测到加密 ({enc_xp3}/{total_xp3} 个 XP3 含加密条目)"
    elif info.engine == "KiriKiri":
        enc_summary = "散装 KiriKiri 资源（无顶层 XP3）"
    else:
        enc_summary = f"非 XP3 归档 ({info.engine} 引擎)"

    all_warnings = list(info.warnings) + list(enc_warnings)
    recommended_mode = recommend_output_mode(info)
    large_plan = None
    if info.engine == "KiriKiri" and (
        info.total_size >= APK_SIZE_WARNING_BYTES or any(archive.protection == "hxv4" for archive in info.xp3_files)
    ):
        large_plan = analyze_hxv4_game(game_dir)
        all_warnings.extend(f"[{item.code}] {item.title}" for item in large_plan.blockers
                            if item.code not in " ".join(all_warnings))
    if recommended_mode == "unsupported":
        all_warnings.append(
            "RPG 转换暂缓，本阶段只处理视觉小说。" if info.engine.startswith("RPG Maker")
            else engine_import_hint(info)
        )
    if info.engine_evidence:
        all_warnings.append("识别依据：" + "，".join(info.engine_evidence))

    if progress_cb:
        progress_cb(100, "游戏分析完成")

    return AnalysisResult(
        game_info=info,
        encoding_report=enc_report,
        detected_encodings=enc_counts,
        primary_encoding=primary_enc,
        encoding_warnings=enc_warnings,
        encryption_summary=enc_summary,
        has_encrypted_xp3=has_enc,
        recommended_mode=recommended_mode,
        suggested_package=make_package_name(info.name),
        all_warnings=all_warnings,
        large_game_plan=large_plan,
    )


# ---------------------------------------------------------------------------
# ADB Device Probe + One-Click Deploy
# ---------------------------------------------------------------------------

def probe_connected_devices(adb_path: Optional[str] = None) -> List[DeviceSummary]:
    """Probe connected Android devices using galaapk.device_probe."""
    pairs = probe_all_devices(adb_path=adb_path)
    summaries: List[DeviceSummary] = []
    for dev, prof in pairs:
        res_str = f"{dev.screen_width}x{dev.screen_height}" if dev.screen_width and dev.screen_height else "Unknown"
        notes = list(prof.notes) + list(prof.target_sdk_notes)
        summaries.append(
            DeviceSummary(
                serial=dev.serial,
                model=dev.model or dev.brand or "Android Device",
                android_version=dev.android_release or "Unknown",
                api_level=dev.sdk_int,
                abis=list(dev.abilist),
                resolution=res_str,
                ram_mb=dev.total_ram_mb,
                recommended_abis=list(prof.abis) or ["arm64-v8a"],
                recommended_orientation=prof.orientation or "sensorLandscape",
                recommended_notes=notes,
                raw_device=dev,
                raw_profile=prof,
            )
        )
    return summaries


def _run_adb(args: List[str], adb_path: Optional[str] = None, timeout: int = 15) -> subprocess.CompletedProcess:
    adb_exe = find_adb(adb_path)
    if not adb_exe:
        raise PorterError(
            code="E5001",
            title="未找到 ADB 可执行文件",
            reason="系统 PATH 中未检测到 adb，无法与手机通信。",
            suggestion="请安装 Android Platform-Tools 并将 adb 所在目录添加到系统 PATH。",
        )
    creationflags = subprocess.CREATE_NO_WINDOW if os.name == "nt" and hasattr(subprocess, "CREATE_NO_WINDOW") else 0
    return subprocess.run(
        [adb_exe, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        creationflags=creationflags,
    )


def _has_aligned_elf_segments(library, page_size: int) -> bool:
    header = library.read(64)
    if len(header) < 64 or header[:4] != b"\x7fELF" or header[5] != 1:
        return False
    if header[4] == 2:
        offset, _flags, _header_size, entry_size, count = struct.unpack_from("<Q8xI3H", header, 32)
        entry_format = "<II6Q"
    elif header[4] == 1:
        offset, _flags, _header_size, entry_size, count = struct.unpack_from("<I4xI3H", header, 28)
        entry_format = "<8I"
    else:
        return False
    if entry_size < struct.calcsize(entry_format) or count > 1024:
        return False
    library.seek(offset)
    found_load = False
    for _ in range(count):
        raw = library.read(entry_size)
        if len(raw) != entry_size:
            return False
        entry = struct.unpack_from(entry_format, raw)
        if entry[0] == 1:
            found_load = True
            file_offset, vaddr = entry[2:4] if header[4] == 2 else entry[1:3]
            if entry[-1] < page_size or (file_offset - vaddr) % page_size:
                return False
    return found_load


def _report_from_log(log: str) -> Optional[Dict[str, Any]]:
    for line in reversed(log.splitlines()):
        _, marker, payload = line.partition("[GALAAPK_CRASH] ")
        if marker and payload.startswith("{"):
            try:
                parsed = json.loads(payload)
            except json.JSONDecodeError:
                continue
            if isinstance(parsed, dict) and parsed.get("error_code"):
                return parsed
    return None


def collect_android_report(package_name: str, device_serial: str = "") -> Optional[Dict[str, Any]]:
    """Read the latest structured error for the selected app's current process."""
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+", package_name):
        raise PorterError(code="E5004", title="无效的应用包名", reason=package_name)
    if not device_serial:
        devices = probe_connected_devices()
        if len(devices) != 1:
            raise PorterError(code="E5002", reason="请选择已连接的目标设备。")
        device_serial = devices[0].serial
    prefix = ["-s", device_serial]
    running = _run_adb([*prefix, "shell", "pidof", package_name], timeout=8)
    for pid in running.stdout.split():
        if pid.isdecimal():
            logs = _run_adb([*prefix, "logcat", "-d", "--pid=" + pid, "-s", "SDL/APP:V"], timeout=12)
            if report := _report_from_log(logs.stdout):
                return report
    return None


def deploy_apk_to_device(
    apk_path: str,
    package_name: str,
    device_serial: Optional[str] = None,
    activity: str = DEFAULT_KRKR_ACTIVITY,
    adb_path: Optional[str] = None,
    log_cb: LogCallback = None,
    external_game_dir: str = "",
) -> DeployResult:
    """Install and launch the built APK via ADB, then check for immediate crashes."""
    def _log(msg: str, level: str = "info") -> None:
        if log_cb:
            log_cb(msg, level)

    if not os.path.isfile(apk_path):
        raise FileNotFoundError(f"待部署的 APK 不存在: {apk_path}")
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+", package_name):
        raise PorterError(code="E5004", title="无效的应用包名", reason=package_name)
    with zipfile.ZipFile(apk_path) as apk:
        external_index = json.loads(apk.read(EXTERNAL_MANIFEST)) if EXTERNAL_MANIFEST in apk.namelist() else None
        easyrpg_index = json.loads(apk.read(EASYRPG_METADATA)) if EASYRPG_METADATA in apk.namelist() else None
        hiraku_index = json.loads(apk.read(HIRAKU_METADATA)) if HIRAKU_METADATA in apk.namelist() else None
    if hiraku_index:
        if hiraku_index["package"] != package_name:
            raise PorterError(code="E5004", title="包名与 APK 不一致", reason=package_name)
        if activity == DEFAULT_KRKR_ACTIVITY:
            activity = HIRAKU_ACTIVITY
    if easyrpg_index:
        if easyrpg_index["package"] != package_name:
            raise PorterError(code="E5004", title="包名与 APK 不一致", reason=package_name)
        if activity == DEFAULT_KRKR_ACTIVITY:
            activity = EASYRPG_ACTIVITY
    if external_index:
        if external_index["package"] != package_name:
            raise PorterError(code="E5004", title="包名与 APK 不一致", reason=package_name)
        if not external_game_dir:
            raise PorterError(code="E5005", title="外置数据 APK 需要 XP3 目录", reason=apk_path)
        if activity == DEFAULT_KRKR_ACTIVITY:
            activity = EXTERNAL_ACTIVITY

    serial = device_serial
    if not serial:
        devs = probe_connected_devices(adb_path=adb_path)
        if not devs:
            raise PorterError(
                code="E5002",
                title="未检测到已连接的 ADB 设备",
                reason="adb devices 未返回任何在线设备。",
                suggestion="请连接手机 USB 调试或使用 `adb connect <ip:port>` 无线连接后重试。",
            )
        if len(devs) > 1:
            raise PorterError(code="E5002", title="检测到多个在线设备", reason="请选择要部署的设备。")
        serial = devs[0].serial

    if external_game_dir:
        external_info = detect_game(external_game_dir)
        archives = [x for x in external_info.xp3_files if x.filename.lower() != "plugin.xp3"]
        if not any(x.filename.lower() == "data.xp3" for x in archives):
            raise PorterError(code="E1003", title="外置数据缺少 data.xp3", reason=external_game_dir)
        if external_index and {x.filename for x in archives} != set(external_index["archives"]):
            missing = sorted(set(external_index["archives"]) - {x.filename for x in archives})
            extra = sorted({x.filename for x in archives} - set(external_index["archives"]))
            raise PorterError(
                code="E5005", title="XP3 目录与引导 APK 的归档清单不一致",
                reason=f"缺少：{', '.join(missing) or '无'}。多出：{', '.join(extra) or '无'}。",
            )
        blocked_archives = [x.filename for x in archives if x.error or x.is_encrypted]
        if blocked_archives:
            raise PorterError(
                code="E2001", title="外置数据仍需预处理", reason=", ".join(blocked_archives),
                suggestion="选择预处理后的 XP3 目录，保留构建引导 APK 时使用的归档名称。",
            )

    prefix = ["-s", serial]
    _log(f"[ADB] 目标设备: {serial}", "info")
    page = _run_adb([*prefix, "shell", "getconf", "PAGE_SIZE"], adb_path=adb_path, timeout=8)
    if page.returncode == 0 and page.stdout.strip().isdecimal() and int(page.stdout) >= 16384:
        abi_result = _run_adb([*prefix, "shell", "getprop", "ro.product.cpu.abilist"], adb_path=adb_path, timeout=8)
        with zipfile.ZipFile(apk_path) as apk:
            libs = [name for name in apk.namelist() if name.startswith("lib/") and name.endswith(".so")]
            primary = next((abi for abi in abi_result.stdout.strip().split(",")
                            if abi and any(name.startswith(f"lib/{abi}/") for name in libs)), None)
            unaligned = []
            for name in libs:
                if primary and not name.startswith(f"lib/{primary}/"):
                    continue
                with apk.open(name) as library:
                    if not _has_aligned_elf_segments(library, int(page.stdout)):
                        unaligned.append(name)
        if unaligned:
            _log("[ADB] 当前设备使用 16 KiB 页，以下 ELF 段未对齐：" + ", ".join(unaligned), "warn")
    _log(f"[ADB] 正在安装 APK: {apk_path} ...", "info")
    inst = _run_adb([*prefix, "install", "-r", apk_path], adb_path=adb_path, timeout=180)
    if inst.returncode != 0 or "Failure" in inst.stdout or "Failure" in inst.stderr:
        raise PorterError(
            code="E5003",
            title="ADB 安装 APK 失败",
            reason=(inst.stdout + "\n" + inst.stderr).strip(),
            suggestion="请检查手机存储空间、是否允许 USB 安装，或卸载旧签名版本后重试。",
        )
    _log("[ADB] APK 安装成功。", "success")

    comp = f"{package_name}/{activity}"
    if external_game_dir:
        if external_index:
            _log("[ADB] 初始化应用自己的外置文件目录。")
            prepared = _run_adb([*prefix, "shell", "am", "start", "-W", "-n", comp], adb_path=adb_path, timeout=25)
            if prepared.returncode != 0 or "Error:" in prepared.stdout + prepared.stderr:
                raise PorterError(code="E5004", title="外置目录初始化失败", reason=prepared.stdout + prepared.stderr)
            _run_adb([*prefix, "shell", "am", "force-stop", package_name], adb_path=adb_path, timeout=8)
        _log("[ADB] 正在推送外置 XP3 数据。")
        pushed = deploy_external_data_via_adb(serial, package_name, external_game_dir, adb_path=adb_path)
        if not pushed.success:
            raise PorterError(
                code="E5005", title="外置 XP3 推送失败", reason=pushed.error or pushed.remote_dir,
                suggestion="检查设备剩余空间与连接状态后重新部署。",
                details=pushed.to_dict(),
            )
        _log(f"[ADB] 已推送 {len(pushed.files)} 个 XP3。", "success")

    _log(f"[ADB] 正在启动应用: {comp} ...", "info")
    clock = _run_adb([*prefix, "shell", "date", "+%m-%dT%H:%M:%S.000"], adb_path=adb_path, timeout=8)
    start_time = clock.stdout.strip().replace("T", " ")
    launch = _run_adb([*prefix, "shell", "am", "start", "-W", "-n", comp], adb_path=adb_path, timeout=25)
    launch_output = (launch.stdout + "\n" + launch.stderr).strip()
    if launch.returncode != 0 or re.search(r"(?im)^\s*(?:error\b|exception\b|status:\s*timeout)", launch_output):
        raise PorterError(code="E5004", title="APK 启动失败", reason=launch_output or str(launch.returncode))
    _log("[ADB] 应用已启动，正在检查启动日志。", "success")

    launch_proc = _run_adb([*prefix, "shell", "pidof", package_name], adb_path=adb_path, timeout=8) if hiraku_index else None
    time.sleep(3.0)
    log_args = ["-T", start_time] if clock.returncode == 0 and re.fullmatch(
        r"\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.000", start_time
    ) else ["-t", "120"]
    lc = _run_adb([*prefix, "logcat", "-d", *log_args], adb_path=adb_path, timeout=10)
    proc = _run_adb([*prefix, "shell", "pidof", package_name], adb_path=adb_path, timeout=8)
    pids = set(proc.stdout.split()) if proc.returncode == 0 else set()
    if launch_proc and launch_proc.returncode == 0:
        pids.update(launch_proc.stdout.split())
    pid_pattern = "|".join(re.escape(pid) for pid in pids if pid.isdigit())
    package_pattern = re.escape(package_name)
    relevant_lines = [
        line for line in lc.stdout.splitlines()
        if re.search(rf"(?<![\w.]){package_pattern}(?![\w.])", line)
        or (pid_pattern and re.match(rf"^\S+\s+\S+\s+(?:{pid_pattern})\s", line))
    ]
    if hiraku_index:
        engine_lines = [
            line for line in relevant_lines
            if any(marker in line for marker in (
                "hiraku_engine", "hdp://main.hdp/", "RustStdoutStderr", "Fatal signal", "Abort message",
            ))
        ]
        log_tail = "\n".join(engine_lines or relevant_lines)[-4000:]
    else:
        log_tail = "\n".join(relevant_lines)[-4000:]
    crash_detected = (
        any("[GALAAPK_CRASH]" in line or "FATAL EXCEPTION" in line
            or f"Process: {package_name}, PID:" in line
            or (hiraku_index and ("panicked at" in line or "Fatal signal" in line))
            or "Script exception raised" in line or "[galaapk-bootstrap] Boot error:" in line
            or "[galaapk-bootstrap] External data.xp3 not found" in line for line in relevant_lines)
        or (proc.returncode == 1 and not proc.stdout.strip())
    )
    crash_report: Optional[Dict[str, Any]] = None

    if crash_detected:
        _log("[ADB] 检测到移动端异常或目标进程退出。", "warn")
        crash_report = _report_from_log("\n".join(relevant_lines))
        if crash_report is None:
            pull_cmd = _run_adb(
                [*prefix, "shell", "run-as", package_name, "cat", "files/crash_report.json"],
                adb_path=adb_path, timeout=8,
            )
            if pull_cmd.returncode == 0 and pull_cmd.stdout.strip().startswith("{"):
                try:
                    crash_report = json.loads(pull_cmd.stdout)
                except json.JSONDecodeError:
                    pass
    else:
        _log("[ADB] 启动稳定，未检测到崩溃日志。", "success")

    return DeployResult(
        device_serial=serial,
        package_name=package_name,
        activity=activity,
        installed=True,
        launched=True,
        crash_detected=crash_detected,
        crash_report=crash_report,
        log_tail=log_tail,
    )


# ---------------------------------------------------------------------------
# Visual novel conversion and APK packaging
# ---------------------------------------------------------------------------

@contextlib.contextmanager
def _stage_file(path: str):
    parent = Path(path).absolute().parent
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".gala-build-", dir=parent) as folder:
        staged = Path(folder) / Path(path).name
        yield str(staged)
        os.replace(staged, path)


def _parse_bridge_source(engine: str, config: ConversionConfig, title: str) -> IRProject:
    if engine == "NScripter":
        return parse_nscripter(config.game_dir, title=title, encoding=config.script_encoding)
    if engine == "Softpal":
        try:
            project = parse_softpal(config.game_dir, title=title, encoding=config.script_encoding)
        except (ValueError, OSError) as exc:
            raise PorterError(code="E1004", title="无法读取 SoftPal 归档", reason=str(exc)) from exc
        if not project.scenes:
            raise PorterError(
                code="E1002", title="未找到可转译的 SoftPal 脚本",
                reason="SCRIPT.SRC 中没有可识别的对话字节码。",
            )
        return project
    try:
        project = parse_artemis(config.game_dir, title=title, encoding=config.script_encoding)
    except (ValueError, OSError) as exc:
        raise PorterError(code="E1004", title="无法读取 Artemis PFS", reason=str(exc)) from exc
    if not any(op.op == Opcode.SAY.value for op in project.all_ops()):
        failures = project.metadata["artemis_script_errors"]
        reason = failures[0]["reason"] if failures else "未在 PF6/PF8 或散装 AST 中找到可转译的对话。"
        raise PorterError(code="E1002", title="未找到可转译的 Artemis AST 脚本", reason=reason)
    return project


def _parse_visual_novel(info: GameInfo, config: ConversionConfig, title: str) -> IRProject:
    if info.engine != "KiriKiri":
        return _parse_bridge_source(info.engine, config, title)
    archive = next((item for item in info.xp3_files if item.filename.lower() == "data.xp3"), None)
    if archive is None:
        return parse_kag_directory(config.game_dir, title=title, encoding=config.script_encoding)
    if not (archive.is_encrypted or archive.error):
        return parse_kag_xp3(archive.path, title=title, encoding=config.script_encoding)
    probe = probe_xp3_encryption(archive.path)
    if not probe.decrypted_ok or probe.suggested_filter is None:
        raise PorterError(
            code="E2001", title="无法读取 KiriKiri 脚本归档",
            reason=f"{archive.filename} 无法解析或使用当前不支持的加密。",
            suggestion="请提供已解包的游戏目录或可读取的 XP3。",
        )
    with tempfile.TemporaryDirectory(prefix="gala-hiraku-xp3-") as folder:
        plain = str(Path(folder) / "data.xp3")
        decrypt_xp3_to_plain(archive.path, plain, probe.suggested_filter)
        return parse_kag_xp3(plain, title=title, encoding=config.script_encoding)


def run_conversion(
    config: ConversionConfig,
    progress_cb: ProgressCallback = None,
    log_cb: LogCallback = None,
) -> ConversionResult:
    """Build the single supported output, a Hiraku Android APK."""
    def progress(percent: int, message: str) -> None:
        if progress_cb:
            progress_cb(percent, message)
        if log_cb:
            log_cb(message, "info")

    if config.output_mode not in ("", "auto", "apk"):
        raise PorterError(code="E4000", title="仅支持输出 Hiraku APK", reason=config.output_mode)
    selected_dir = resolve_game_directory(config.game_dir) if config.game_dir else ""
    if not os.path.isdir(selected_dir):
        raise FileNotFoundError(f"游戏目录不存在: {config.game_dir}")
    progress(5, "正在识别视觉小说源格式…")
    info = detect_game(selected_dir)
    if recommend_output_mode(info) != "apk":
        reason = "RPG 转换暂缓，本阶段只处理视觉小说。" if info.engine.startswith("RPG Maker") else engine_import_hint(info)
        raise PorterError(code="E1002", title="源格式尚未接入 Hiraku APK", reason=f"{info.engine}。{reason}")
    if set(config.abis or ["arm64-v8a"]) != {"arm64-v8a"}:
        raise PorterError(code="E4000", title="Hiraku v0.1.7 仅提供 ARM64 运行库", reason=", ".join(config.abis))
    config = replace(config, game_dir=info.root_dir)
    app_name = config.app_name.strip() or info.name
    package_name = config.package_name.strip() or make_package_name(app_name)
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+", package_name):
        raise PorterError(code="E4000", title="无效的应用包名", reason=package_name)
    default_path = Path(default_output_path(app_name, "apk"))
    output = Path(config.output_path.strip()) if config.output_path.strip() else default_path
    if output.is_dir():
        output /= default_path.name
    elif output.suffix.lower() != ".apk":
        output = output.with_name(output.name + ".apk")
    output = output.absolute()
    _guard_output_path(str(output), selected_dir)
    _guard_output_path(config.keystore_dir, selected_dir, directory=True)

    progress(20, f"正在解析 {info.engine} 脚本…")
    project = _parse_visual_novel(info, config, app_name)
    rules = apply_rules_to_project(project, IR_RULES_PATH)
    if not any(op.op == Opcode.SAY.value and op.args.get("text") for op in project.all_ops()):
        raise PorterError(code="E1002", title="未找到可转译的视觉小说对话", reason=config.game_dir)
    progress(50, "正在生成 Hiraku 对话预览…")
    with _stage_file(str(output)) as staged:
        work = Path(staged).parent
        assets = work / "story"
        preview = emit_hiraku_assets(project, assets)
        if config.custom_font:
            font = Path(config.custom_font)
            if not font.is_file() or font.suffix.lower() not in (".ttf", ".otf", ".ttc"):
                raise PorterError(code="E4000", title="字体文件不可用", reason=config.custom_font)
            font_dir = assets / "fonts"
            font_dir.mkdir()
            filename = "custom" + font.suffix.lower()
            shutil.copyfile(font, font_dir / filename)
            (font_dir / "custom.font.hson").write_text(f'.{{font: "{filename}"}}\n', encoding="utf-8")
        hdp = work / "main.hdp"
        pack_hdp(assets, hdp)
        progress(80, "正在封装并签名 Hiraku APK…")
        build_hiraku_apk(
            config.template_apk, staged, hdp, config.keystore_dir,
            package_name, app_name, config.orientation,
            {"runtime": HIRAKU_RELEASE_TAG, "source_engine": info.engine, "preview": preview},
        )
    progress(100, "Hiraku APK 已生成")
    pending = "、".join(f"{op} ×{count}" for op, count in preview["unimplemented_ops"].items())
    notes = [
        f"{info.engine} → Hiraku {HIRAKU_RELEASE_TAG}",
        f"线性对话预览：{preview['scene']}，{preview['dialogue_lines']} 句，"
        f"其余 {preview['omitted_scenes']} 个场景未接入。应用规则 {rules} 条。",
        "背景、立绘、音频、选项和原作流程待接入。",
    ]
    if pending:
        notes.append(f"预览场景未转译的指令：{pending}。")
    if config.icon_path:
        notes.append("演示版使用默认图标，自定义图标待接入。")
    return ConversionResult("apk", str(output), package_name, app_name, output.stat().st_size, notes)


class CrashServerController:
    """In-process manager for CrashReportServer + report fetcher."""

    def __init__(self, host: str = "127.0.0.1", port: int = 18765) -> None:
        self.host = host
        self.port = port
        self._server: Optional[CrashReportServer] = None
        self._running = False

    @property
    def is_running(self) -> bool:
        return self._running and self._server is not None

    @property
    def base_url(self) -> str:
        return f"http://{self.host}:{self.port}"

    def start(
        self,
        host: Optional[str] = None,
        port: Optional[int] = None,
        storage_dir: Optional[str] = None,
    ) -> str:
        if host:
            self.host = host
        if port is not None:
            self.port = port
        if self.is_running:
            return self.base_url

        self.storage_dir = storage_dir
        self._server = CrashReportServer(host=self.host, port=self.port, storage_dir=storage_dir)
        url = self._server.start(background=True)
        if hasattr(self._server, "port"):
            self.port = int(self._server.port)
        self._running = True
        return url or self.base_url

    def stop(self) -> None:
        if self._server is not None:
            try:
                self._server.stop()
            finally:
                self._server = None
                self._running = False

    @staticmethod
    def fetch_reports(server_url: str, timeout: float = 4.0) -> List[Dict[str, Any]]:
        endpoint = server_url.rstrip("/") + "/api/reports"
        req = urllib.request.Request(endpoint, method="GET")
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            data = json.loads(body) if body.strip() else []
            if isinstance(data, list):
                return data
            if isinstance(data, dict):
                return list(data.get("reports") or data.get("items") or [])
            return []
