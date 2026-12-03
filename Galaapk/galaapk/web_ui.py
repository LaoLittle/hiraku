"""Local HTTP + JSON API Desktop Server for Galaapk Modern Anime Frosted-Glass UI.

Serves the single-page frosted-glass anime workbench (inspired by xipan-server)
and launches a native frameless Chrome/Edge --app window on Windows while keeping
native Windows Explorer file/folder dialogs via hidden Tk root.
"""
from __future__ import annotations

import json
import mimetypes
import os
import shutil
import socket
import subprocess
import sys
import threading
import time
import urllib.parse
import webbrowser
from dataclasses import asdict
from datetime import datetime
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

from .anime_ui import resolve_asset_path
from .pipeline import (
    AnalysisResult,
    ConversionConfig,
    ConversionResult,
    CrashServerController,
    DEFAULT_CRASH_SERVER_URL,
    DEFAULT_OUTPUT_DIR,
    DEFAULT_TEMPLATE,
    DeployResult,
    DeviceSummary,
    ErrorDiagnostic,
    OUTPUT_SUFFIXES,
    analyze_game,
    classify_exception,
    collect_android_report,
    default_output_path,
    deploy_apk_to_device,
    export_diagnostic_report,
    probe_connected_devices,
    resolve_game_directory,
    run_conversion,
    upload_diagnostic_report,
)
from .smart_recommend import DEVICE_PRESETS, SmartPlan, compute_smart_plan

DEFAULT_BROWSE_DIR = r"f:\gal" if os.path.isdir(r"f:\gal") else os.path.expanduser("~")

WALLPAPER_APIS = [
    {"id": "builtin", "name": "内置二次元晴空樱花轮播（离线秒开）", "url": ""},
    {"id": "alcy_pc", "name": "栗次元 · 二次元风景/横屏 (t.alcy.cc/pc)", "url": "https://t.alcy.cc/pc"},
    {"id": "alcy_ycy", "name": "栗次元 · 二次元萌图 (t.alcy.cc/ycy)", "url": "https://t.alcy.cc/ycy"},
    {"id": "loliapi", "name": "LoliAPI · 随机 ACG 横屏 (loliapi.com)", "url": "https://www.loliapi.com/acg/pc/"},
    {"id": "dmoe", "name": "樱花随机二次元图 (dmoe.cc)", "url": "https://www.dmoe.cc/random.php"},
]


def _serialize_device(d: DeviceSummary) -> Dict[str, Any]:
    return {
        "serial": d.serial,
        "model": d.model,
        "android_version": d.android_version,
        "api_level": d.api_level,
        "abis": list(d.abis),
        "resolution": d.resolution,
        "ram_mb": d.ram_mb,
        "recommended_abis": list(d.recommended_abis),
        "recommended_orientation": d.recommended_orientation,
        "recommended_notes": list(d.recommended_notes),
        "display_label": d.display_label,
    }


def _serialize_analysis(a: Optional[AnalysisResult]) -> Optional[Dict[str, Any]]:
    if a is None:
        return None
    info = a.game_info
    return {
        "name": info.name,
        "engine": info.engine,
        "root_dir": info.root_dir,
        "total_size": info.total_size,
        "encryption_summary": a.encryption_summary,
        "has_encrypted_xp3": a.has_encrypted_xp3,
        "detected_encodings": dict(a.detected_encodings),
        "primary_encoding": a.primary_encoding,
        "fonts": [os.path.basename(f) for f in info.fonts],
        "font_paths": list(info.fonts),
        "recommended_mode": a.recommended_mode,
        "suggested_package": a.suggested_package,
        "warnings": list(a.all_warnings),
    }


def _serialize_plan(p: Optional[SmartPlan]) -> Optional[Dict[str, Any]]:
    if p is None:
        return None
    return {
        "recommended_mode": p.recommended_mode,
        "mode_display_name": p.mode_display_name,
        "auto_mode": p.auto_mode,
        "selected_mode": p.selected_mode,
        "available_modes": p.available_modes,
        "action_button_text": p.action_button_text,
        "quick_formats": [{"key": k, "label": lbl} for k, lbl in p.quick_formats],
        "abis": list(p.abis),
        "orientation": p.orientation,
        "control_preset": p.control_preset,
        "lossless_quality": p.lossless_quality,
        "script_encoding": p.script_encoding,
        "device_source_badge": p.device_source_badge,
        "device_summary_text": p.device_summary_text,
        "stability_badges": list(p.stability_badges),
        "reason_lines": list(p.reason_lines),
        "risk_level": p.risk_level,
    }


def _open_native_dialog(kind: str, initial_dir: str = "") -> str:
    """Open a native Windows Explorer folder/file picker using a hidden Tk root."""
    import tkinter as tk
    from tkinter import filedialog

    init = initial_dir if initial_dir and os.path.isdir(initial_dir) else DEFAULT_BROWSE_DIR
    if not os.path.isdir(init):
        init = os.path.expanduser("~")
    root = tk.Tk()
    root.withdraw()
    try:
        root.attributes("-topmost", True)
    except Exception:
        pass
    try:
        if kind == "dir":
            chosen = filedialog.askdirectory(title="选择 Galgame / RPG / SLG 游戏目录", initialdir=init)
        elif kind == "game":
            chosen = filedialog.askopenfilename(title="选择游戏主程序、归档或脚本", initialdir=init)
            if chosen:
                chosen = resolve_game_directory(chosen)
        elif kind == "icon":
            chosen = filedialog.askopenfilename(
                title="选择自定义应用图标",
                initialdir=init,
                filetypes=[("Image Files", "*.png *.jpg *.jpeg *.ico *.bmp"), ("All Files", "*.*")],
            )
        elif kind == "font":
            chosen = filedialog.askopenfilename(
                title="选择自定义字体文件",
                initialdir=init,
                filetypes=[("Font Files", "*.ttf *.otf *.ttc"), ("All Files", "*.*")],
            )
        elif kind == "apk":
            chosen = filedialog.askopenfilename(
                title="选择要部署的 APK 文件",
                initialdir=DEFAULT_OUTPUT_DIR if os.path.isdir(DEFAULT_OUTPUT_DIR) else init,
                filetypes=[("Android APK", "*.apk")],
            )
        else:
            chosen = filedialog.askdirectory(title="选择输出目录", initialdir=DEFAULT_OUTPUT_DIR)
        return chosen or ""
    finally:
        try:
            root.destroy()
        except Exception:
            pass


class WebAppState:
    """Thread-safe backend controller for the frosted-glass anime workbench."""

    def __init__(self) -> None:
        self._lock = threading.RLock()
        self.busy: bool = False
        self.progress: int = 0
        self.status_text: str = "就绪 — 导入游戏目录即可全自动识别并任意转换格式"
        self.devices: List[DeviceSummary] = []
        self.selected_device_serial: str = ""
        self.selected_preset_id: str = "auto_mobile"
        self.format_override: Optional[str] = None
        self.current_analysis: Optional[AnalysisResult] = None
        self.current_plan: SmartPlan = compute_smart_plan(None)
        self.last_conversion: Optional[ConversionResult] = None
        self.last_deploy: Optional[DeployResult] = None
        self.current_diagnostic: Optional[ErrorDiagnostic] = None
        self.logs: List[Dict[str, str]] = []
        self.crash_server = CrashServerController()
        self.crash_url: str = DEFAULT_CRASH_SERVER_URL
        self.shutdown_event = threading.Event()

    def append_log(self, msg: str, level: str = "info") -> None:
        ts = datetime.now().strftime("%H:%M:%S")
        with self._lock:
            self.logs.append({"ts": ts, "level": level, "msg": str(msg)})
            if len(self.logs) > 600:
                self.logs = self.logs[-450:]

    def set_progress(self, pct: int, text: str) -> None:
        with self._lock:
            self.progress = max(0, min(100, int(pct)))
            self.status_text = text

    def _active_device(self) -> Optional[DeviceSummary]:
        if self.selected_device_serial:
            for d in self.devices:
                if d.serial == self.selected_device_serial:
                    return d
        return self.devices[0] if (self.devices and self.selected_preset_id == "__adb__") else None

    def recompute_plan(
        self,
        *,
        device_serial: Optional[str] = None,
        preset_id: Optional[str] = None,
        format_override: Optional[str] = None,
        clear_override: bool = False,
    ) -> SmartPlan:
        with self._lock:
            if device_serial is not None:
                self.selected_device_serial = device_serial
            if preset_id is not None:
                self.selected_preset_id = preset_id
            if clear_override:
                self.format_override = None
            elif format_override is not None:
                self.format_override = format_override or None

            active_dev = None
            if self.selected_device_serial:
                for d in self.devices:
                    if d.serial == self.selected_device_serial:
                        active_dev = d
                        break
            plan = compute_smart_plan(
                self.current_analysis,
                connected_device=active_dev,
                preset_id=self.selected_preset_id if active_dev is None else "auto_mobile",
                user_format_override=self.format_override,
            )
            self.current_plan = plan
            return plan

    def _record_exception(self, exc: BaseException, context: Dict[str, Any]) -> None:
        diag = classify_exception(exc)
        diag.details.update(context)
        with self._lock:
            self.busy = False
            self.current_diagnostic = diag
            self.status_text = f"发生错误 [{diag.code}] {diag.title} — 已记录到错误诊断中心"
        self.append_log(f"[{diag.code}] {diag.title}: {diag.reason}", "error")

    def _run_bg(self, label: str, fn: Callable[[], Any], on_done: Callable[[Any], None]) -> bool:
        with self._lock:
            if self.busy:
                return False
            self.busy = True
            self.progress = 5
            self.status_text = f"正在执行: {label}..."

        def _worker() -> None:
            try:
                res = fn()
                on_done(res)
                with self._lock:
                    self.busy = False
            except BaseException as exc:
                self._record_exception(exc, {"task": label})

        threading.Thread(target=_worker, daemon=True, name=f"web-{label}").start()
        return True

    def start_probe_devices(self) -> bool:
        self.append_log("正在通过 ADB 检测已连接的手机设备...", "info")

        def _done(devs: List[DeviceSummary]) -> None:
            with self._lock:
                self.devices = devs
                if devs:
                    self.selected_device_serial = devs[0].serial
                    self.selected_preset_id = "__adb__"
                    self.progress = 100
                    self.status_text = f"已连接真机: {devs[0].model}（已切换 ADB 实时新推荐）"
                else:
                    self.selected_device_serial = ""
                    if self.selected_preset_id == "__adb__":
                        self.selected_preset_id = "auto_mobile"
                    self.progress = 100
                    self.status_text = "未检测到在线 ADB 设备（已使用手机型号预设）"
            self.recompute_plan()
            if devs:
                self.append_log(f"检测到 {len(devs)} 台设备，已应用 ADB 实时新推荐: {devs[0].model}", "success")
            else:
                self.append_log("未检测到在线 ADB 设备，可直接在下拉框选择手机型号预设。", "warn")

        return self._run_bg("检测手机配置", probe_connected_devices, _done)

    def start_analyze(self, game_dir: str) -> bool:
        def _done(res: AnalysisResult) -> None:
            with self._lock:
                self.current_analysis = res
                self.current_diagnostic = None
                plan = self.recompute_plan()
                self.progress = 100
                self.status_text = f"识别完成: {res.game_info.name} ({res.game_info.engine}) · 当前目标 {plan.mode_display_name}"
            self.append_log(
                f"识别完成: {res.game_info.name} | 引擎={res.game_info.engine} | 自动推荐={plan.auto_mode}",
                "success",
            )

        with self._lock:
            if self.busy:
                return False
            self.current_analysis = None
            self.current_diagnostic = None
            self.recompute_plan()
            self.append_log(f"开始分析游戏目录: {game_dir}", "info")
            return self._run_bg("分析游戏", lambda: analyze_game(game_dir, progress_cb=self.set_progress), _done)

    def start_convert(self, payload: Dict[str, Any]) -> bool:
        game_dir = str(payload.get("game_dir") or "").strip()
        if not game_dir:
            raise ValueError("请先导入游戏目录。")
        abis = payload.get("abis") or self.current_plan.abis or ["arm64-v8a"]
        mode = str(payload.get("output_mode") or "apk")
        script_enc = str(payload.get("script_encoding") or "")
        if script_enc == "自动":
            script_enc = ""

        cfg = ConversionConfig(
            game_dir=game_dir,
            output_mode=mode,
            output_path=str(payload.get("output_path") or "").strip(),
            app_name=str(payload.get("app_name") or "").strip(),
            package_name=str(payload.get("package_name") or "").strip(),
            icon_path=str(payload.get("icon_path") or "").strip(),
            abis=list(abis),
            orientation=str(payload.get("orientation") or self.current_plan.orientation or "sensorLandscape"),
            custom_font=str(payload.get("custom_font") or "").strip(),
            control_preset=str(payload.get("control_preset") or self.current_plan.control_preset or "standard"),
            script_encoding=script_enc,
            lossless_quality=bool(payload.get("lossless_quality", True)),
            crash_server_url=str(payload.get("crash_server_url") or self.crash_url or DEFAULT_CRASH_SERVER_URL),
            template_apk=DEFAULT_TEMPLATE,
            device_serial=self.selected_device_serial,
        )

        def _done(res: ConversionResult) -> None:
            with self._lock:
                self.last_conversion = res
                self.current_diagnostic = None
                self.progress = 100
                self.status_text = f"✨ 转换完成: {res.output_path}"
            self.append_log(f"转换完成 -> {res.output_path} ({res.size_bytes / (1024*1024):.1f} MB)", "success")

        return self._run_bg(
            "转换构建",
            lambda: run_conversion(cfg, progress_cb=self.set_progress, log_cb=self.append_log),
            _done,
        )

    def start_deploy(self, payload: Dict[str, Any]) -> bool:
        apk_path = str(payload.get("apk_path") or "").strip()
        pkg = str(payload.get("package_name") or "").strip()
        ext_dir = str(payload.get("external_game_dir") or "").strip()
        if not apk_path and self.last_conversion and self.last_conversion.mode in ("apk", "external_apk"):
            apk_path = self.last_conversion.output_path
            pkg = pkg or self.last_conversion.package_name
            ext_dir = ext_dir or self.last_conversion.external_game_dir
        if not apk_path or not os.path.isfile(apk_path):
            raise FileNotFoundError("未找到可安装的 APK 文件，请先转换 APK 或在高级模式指定路径。")
        if not pkg:
            raise ValueError("缺少应用包名 (Package ID)。")
        serial = str(payload.get("device_serial") or self.selected_device_serial or "") or None

        def _done(res: DeployResult) -> None:
            with self._lock:
                self.last_deploy = res
                self.progress = 100
                if res.crash_detected:
                    report = res.crash_report or {}
                    self.current_diagnostic = ErrorDiagnostic(
                        code=str(report.get("error_code") or "E5100"),
                        title="移动端运行异常",
                        reason=str(report.get("message") or f"运行 {res.package_name} 时捕获到异常日志。"),
                        suggestion="可查看堆栈详情或上传至报错服务端。",
                        traceback_text=str(report.get("trace") or res.log_tail),
                        details={"package": res.package_name, "mobile_crash_report": report},
                    )
                    self.status_text = f"设备 {res.device_serial} 捕获到运行异常，请查看错误诊断中心"
                else:
                    self.status_text = f"✨ 已成功安装并启动 {res.package_name} ({res.device_serial})"

        return self._run_bg(
            "ADB 一键安装",
            lambda: deploy_apk_to_device(
                apk_path, pkg, device_serial=serial, log_cb=self.append_log, external_game_dir=ext_dir
            ),
            _done,
        )

    def snapshot(self) -> Dict[str, Any]:
        with self._lock:
            conv = None
            if self.last_conversion is not None:
                c = self.last_conversion
                conv = {
                    "mode": c.mode,
                    "output_path": c.output_path,
                    "package_name": c.package_name,
                    "app_name": c.app_name,
                    "size_bytes": c.size_bytes,
                    "notes": list(c.notes),
                    "external_game_dir": c.external_game_dir,
                }
            diag = None
            if self.current_diagnostic is not None:
                d = self.current_diagnostic
                diag = {
                    "code": d.code,
                    "title": d.title,
                    "reason": d.reason,
                    "suggestion": d.suggestion,
                    "traceback_text": d.traceback_text,
                    "details": d.details,
                    "timestamp": d.timestamp,
                }
            return {
                "busy": self.busy,
                "progress": self.progress,
                "status_text": self.status_text,
                "devices": [_serialize_device(d) for d in self.devices],
                "selected_device_serial": self.selected_device_serial,
                "selected_preset_id": self.selected_preset_id,
                "presets": [
                    {
                        "preset_id": p.preset_id,
                        "label": p.label,
                        "short_label": p.short_label,
                        "abis": list(p.abis),
                        "orientation": p.orientation,
                        "android_hint": p.android_hint,
                    }
                    for p in DEVICE_PRESETS
                ],
                "wallpapers": WALLPAPER_APIS,
                "analysis": _serialize_analysis(self.current_analysis),
                "plan": _serialize_plan(self.current_plan),
                "last_conversion": conv,
                "diagnostic": diag,
                "logs": list(self.logs[-250:]),
                "crash_server": {
                    "running": self.crash_server.is_running,
                    "url": self.crash_url,
                },
                "default_output_dir": DEFAULT_OUTPUT_DIR,
            }


def _make_handler(state: WebAppState) -> type[BaseHTTPRequestHandler]:
    ui_index = resolve_asset_path("assets/ui/index.html")
    assets_root = resolve_asset_path("assets")

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return  # keep console clean

        def _send_json(self, data: Any, status: int = 200) -> None:
            raw = json.dumps(data, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def _read_json(self) -> Dict[str, Any]:
            length = int(self.headers.get("Content-Length", "0") or 0)
            if length <= 0:
                return {}
            body = self.rfile.read(length)
            return json.loads(body.decode("utf-8"))

        def do_GET(self) -> None:
            parsed = urllib.parse.urlparse(self.path)
            path = parsed.path
            if path in ("/", "/index.html"):
                if not ui_index.is_file():
                    self._send_json({"error": f"UI not found: {ui_index}"}, 404)
                    return
                data = ui_index.read_bytes()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                return

            if path.startswith("/assets/"):
                rel = path[len("/assets/"):].lstrip("/")
                target = (assets_root / rel).resolve()
                if assets_root.resolve() not in target.parents and target != assets_root.resolve():
                    self.send_error(HTTPStatus.FORBIDDEN)
                    return
                if not target.is_file():
                    self.send_error(HTTPStatus.NOT_FOUND)
                    return
                ctype, _ = mimetypes.guess_type(str(target))
                data = target.read_bytes()
                self.send_response(200)
                self.send_header("Content-Type", ctype or "application/octet-stream")
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Cache-Control", "public, max-age=3600")
                self.end_headers()
                self.wfile.write(data)
                return

            if path == "/api/state":
                self._send_json(state.snapshot())
                return

            if path == "/api/crash-reports":
                qs = urllib.parse.parse_qs(parsed.query)
                url = (qs.get("url") or [state.crash_url])[0]
                try:
                    reports = CrashServerController.fetch_reports(url)
                    self._send_json({"ok": True, "reports": reports})
                except Exception as exc:
                    self._send_json({"ok": False, "reports": [], "error": str(exc)})
                return

            self.send_error(HTTPStatus.NOT_FOUND)

        def do_POST(self) -> None:
            parsed = urllib.parse.urlparse(self.path)
            path = parsed.path
            try:
                body = self._read_json()
                if path == "/api/browse":
                    kind = str(body.get("kind") or "dir")
                    chosen = _open_native_dialog(kind, str(body.get("initial_dir") or ""))
                    result = {"ok": True, "path": chosen}
                    if chosen and kind in ("dir", "game") and body.get("analyze"):
                        result["analysis_started"] = state.start_analyze(chosen)
                    self._send_json(result)
                    return

                if path == "/api/analyze":
                    game_dir = str(body.get("game_dir") or "").strip()
                    if not game_dir:
                        self._send_json({"ok": False, "error": "请选择游戏目录"}, 400)
                        return
                    started = state.start_analyze(game_dir)
                    self._send_json({"ok": started, "busy": not started})
                    return

                if path == "/api/probe-devices":
                    started = state.start_probe_devices()
                    self._send_json({"ok": started, "busy": not started})
                    return

                if path == "/api/plan":
                    plan = state.recompute_plan(
                        device_serial=body.get("device_serial"),
                        preset_id=body.get("preset_id"),
                        format_override=body.get("format_override"),
                        clear_override=bool(body.get("clear_override", False)),
                    )
                    self._send_json({"ok": True, "plan": _serialize_plan(plan)})
                    return

                if path == "/api/convert":
                    started = state.start_convert(body)
                    self._send_json({"ok": started, "busy": not started})
                    return

                if path == "/api/deploy":
                    started = state.start_deploy(body)
                    self._send_json({"ok": started, "busy": not started})
                    return

                if path == "/api/open-output":
                    target = str(body.get("path") or "").strip() or (
                        state.last_conversion.output_path if state.last_conversion else DEFAULT_OUTPUT_DIR
                    )
                    folder = target if os.path.isdir(target) else os.path.dirname(os.path.abspath(target))
                    os.makedirs(folder, exist_ok=True)
                    if sys.platform == "win32":
                        os.startfile(folder)
                    else:
                        subprocess.Popen(["xdg-open", folder])
                    self._send_json({"ok": True, "folder": folder})
                    return

                if path == "/api/logs/clear":
                    with state._lock:
                        state.logs.clear()
                    self._send_json({"ok": True})
                    return

                if path == "/api/crash-server/toggle":
                    if state.crash_server.is_running:
                        state.crash_server.stop()
                        state.append_log("本地报错服务端已停止。", "info")
                    else:
                        url = str(body.get("url") or state.crash_url or DEFAULT_CRASH_SERVER_URL)
                        u = urllib.parse.urlparse(url)
                        started_url = state.crash_server.start(host=u.hostname or "127.0.0.1", port=u.port or 18765)
                        state.crash_url = started_url
                        state.append_log(f"本地报错服务端已启动: {started_url}", "success")
                    self._send_json({"ok": True, "running": state.crash_server.is_running, "url": state.crash_url})
                    return

                if path == "/api/error/upload":
                    url = str(body.get("url") or state.crash_url or DEFAULT_CRASH_SERVER_URL)
                    diag = state.current_diagnostic or ErrorDiagnostic("E0000", "手动诊断快照", "用户主动上报", "无")
                    log_tail = "\n".join(f"[{x['ts']}] {x['msg']}" for x in state.logs[-80:])
                    ok, msg, rid = upload_diagnostic_report(url, diag.to_report_dict(log_tail=log_tail))
                    state.append_log(f"报错上报结果: {msg}", "success" if ok else "warn")
                    self._send_json({"ok": ok, "message": msg, "report_id": rid})
                    return

                if path == "/api/error/export":
                    diag = state.current_diagnostic or ErrorDiagnostic("E0000", "手动诊断快照", "用户主动导出", "无")
                    os.makedirs(DEFAULT_OUTPUT_DIR, exist_ok=True)
                    dest = os.path.join(DEFAULT_OUTPUT_DIR, f"galaapk_error_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json")
                    log_tail = "\n".join(f"[{x['ts']}] {x['msg']}" for x in state.logs[-80:])
                    saved = export_diagnostic_report(diag.to_report_dict(log_tail=log_tail), dest)
                    state.append_log(f"诊断报告已导出: {saved}", "success")
                    self._send_json({"ok": True, "path": saved})
                    return

                if path == "/api/error/read-mobile":
                    pkg = str(body.get("package_name") or (state.last_conversion.package_name if state.last_conversion else ""))
                    serial = str(body.get("device_serial") or state.selected_device_serial or "")
                    rep = collect_android_report(pkg, serial) if pkg else None
                    if rep:
                        with state._lock:
                            state.current_diagnostic = ErrorDiagnostic(
                                code=str(rep.get("error_code") or "E5100"),
                                title="移动端运行异常",
                                reason=str(rep.get("message") or "捕获到移动端异常"),
                                suggestion="请查看堆栈并上报。",
                                traceback_text=str(rep.get("trace") or ""),
                                details={"package": pkg, "mobile_crash_report": rep},
                            )
                    self._send_json({"ok": bool(rep), "report": rep})
                    return

                if path == "/api/shutdown":
                    state.shutdown_event.set()
                    self._send_json({"ok": True})
                    return

                self.send_error(HTTPStatus.NOT_FOUND)
            except BaseException as exc:
                state._record_exception(exc, {"api": path})
                self._send_json({"ok": False, "error": str(exc)}, 500)

    return Handler


def find_chromium_app_browser() -> Optional[str]:
    """Locate Edge or Chrome on Windows to open a native frameless --app desktop window."""
    if sys.platform == "win32":
        candidates = [
            os.path.join(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"), r"Microsoft\Edge\Application\msedge.exe"),
            os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), r"Microsoft\Edge\Application\msedge.exe"),
            os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), r"Google\Chrome\Application\chrome.exe"),
            os.path.join(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"), r"Google\Chrome\Application\chrome.exe"),
            os.path.join(os.environ.get("LOCALAPPDATA", ""), r"Google\Chrome\Application\chrome.exe"),
        ]
        for path in candidates:
            if path and os.path.isfile(path):
                return path
    return shutil.which("msedge") or shutil.which("google-chrome") or shutil.which("chromium")


def start_web_server(port: int = 0) -> tuple[ThreadingHTTPServer, WebAppState, str]:
    """Start the local desktop UI HTTP server on localhost and return (server, state, url)."""
    state = WebAppState()
    server = ThreadingHTTPServer(("127.0.0.1", port), _make_handler(state))
    actual_port = server.server_address[1]
    url = f"http://127.0.0.1:{actual_port}/"
    threading.Thread(target=server.serve_forever, daemon=True, name="gala-web-ui").start()
    return server, state, url


def launch_web_desktop_app(port: int = 0) -> int:
    """Launch Galaapk in a native frameless Edge/Chrome --app desktop window."""
    server, state, url = start_web_server(port=port)
    browser = find_chromium_app_browser()
    try:
        if browser:
            user_data_dir = os.path.join(os.environ.get("LOCALAPPDATA", os.path.expanduser("~")), "Galaapk", "app_profile")
            os.makedirs(user_data_dir, exist_ok=True)
            proc = subprocess.Popen(
                [
                    browser,
                    f"--app={url}",
                    "--window-size=1320,860",
                    f"--user-data-dir={user_data_dir}",
                    "--no-first-run",
                    "--no-default-browser-check",
                ]
            )
            while not state.shutdown_event.is_set():
                if proc.poll() is not None:
                    break
                time.sleep(0.25)
        else:
            webbrowser.open(url)
            while not state.shutdown_event.is_set():
                time.sleep(0.5)
    except KeyboardInterrupt:
        pass
    finally:
        try:
            if state.crash_server.is_running:
                state.crash_server.stop()
        except Exception:
            pass
        server.shutdown()
        server.server_close()
    return 0
