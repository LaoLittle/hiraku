"""Structured error taxonomy, diagnostic report builder, and crash report uploader."""
from __future__ import annotations

import dataclasses
import json
import os
import platform
import sys
import traceback
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timezone
from typing import Any, Dict, List, Optional, Tuple


# Standard error catalog: code -> (default_title, default_suggestion)
ERROR_CATALOG: Dict[str, Tuple[str, str]] = {
    # E1xxx: Engine / detection
    "E1001": (
        "Game directory not found",
        "Check that the selected game folder exists and is accessible.",
    ),
    "E1002": (
        "Unsupported or unrecognized game engine",
        "Verify the folder contains a supported engine (e.g. KiriKiri2/Z with data.xp3 or .tjs/.ks scripts).",
    ),
    "E1003": (
        "Missing core game archive",
        "Ensure data.xp3 (or the main game archive) is present in the root of the game directory.",
    ),
    "E1004": (
        "Corrupted or non-standard archive header",
        "The archive header does not match the standard format; it may be custom-packed or damaged.",
    ),
    # E2xxx: Encryption / plugin
    "E2001": (
        "Encrypted archive detected",
        "Decrypt the XP3 archive or supply an xp3filter/decryption patch before standalone packaging.",
    ),
    "E2002": (
        "Unsupported native Windows plugin",
        "Native .dll/.tpm plugins cannot run directly on Android; check compat shim or Tyranor/Kirikiroid2.",
    ),
    "E2003": (
        "Missing audio or media decoder plugin",
        "Use a runtime template with wuvorbis/FFmpeg support or export a Tyranor/Kirikiroid2 KRKR package.",
    ),
    "E2004": (
        "Closed-source native plugin blocker (E-mote / PSB / AlphaMovie)",
        "Games relying on Win32-only plugins (emoteplayer.dll, psbfile.dll, psd.dll, AlphaMovie.dll) require PC-side unpacking/patching or a compatible emulator.",
    ),
    "E2005": (
        "Hxv4 / obfuscated XP3 encryption detected",
        "Decrypt/unpack Hxv4 XP3 archives on PC (e.g. via KrkrExtract/GARbro) before exporting or building an APK.",
    ),
    # E3xxx: Encoding / asset
    "E3001": (
        "Script encoding detection failed",
        "Inspect the script files manually and specify the source encoding (Shift-JIS, GBK, or UTF-16).",
    ),
    "E3002": (
        "Encoding mismatch or conversion error",
        "Verify the script is valid text (never convert binary/image/audio files) and confirm its encoding.",
    ),
    "E3003": (
        "Missing or unreadable asset/font",
        "Check that the selected font or icon file exists and has read permissions.",
    ),
    "E3004": (
        "Lossless export or file copy error",
        "Check available disk space and write permissions on the output directory.",
    ),
    # E4xxx: Build / sign
    "E4001": (
        "Template APK missing or invalid",
        "Ensure templates/krkrsdl2.apk exists and is a valid ZIP/APK archive.",
    ),
    "E4002": (
        "Manifest or resource table patching failed",
        "Check the app name, package ID, and orientation settings for invalid characters.",
    ),
    "E4003": (
        "APK packaging or alignment failed",
        "Ensure sufficient free disk space in the output directory and retry the build.",
    ),
    "E4004": (
        "APK signing or keystore error",
        "Verify the keystore directory is writable and the signing certificate/key are valid.",
    ),
    "E4005": (
        "Game data exceeds single-APK size limit (>2 GiB)",
        "Use 'Standard KRKR Package Export' (for Tyranor/Kirikiroid2) or external data/OBB mode instead of embedding >2 GiB into one APK.",
    ),
    # E5xxx: Device / deploy
    "E5001": (
        "ADB executable not found",
        "Install Android Platform-Tools and ensure 'adb' is on PATH.",
    ),
    "E5002": (
        "No Android device connected or unauthorized",
        "Enable USB/Wireless Debugging on your phone, connect it, and accept the RSA authorization prompt.",
    ),
    "E5003": (
        "Android device probe failed",
        "Reconnect ADB and verify 'adb devices' shows the device in 'device' state.",
    ),
    "E5004": (
        "APK install or launch failed",
        "Check device ABI compatibility, free storage, and whether an older conflicting signature is installed.",
    ),
    "E5005": (
        "Crash report upload failed",
        "Confirm the Crash Report Server is running and reachable at the configured URL.",
    ),
    # E9xxx: Fallback
    "E9000": (
        "Unexpected internal error",
        "Save or upload the diagnostic report so the issue can be investigated.",
    ),
}


VALID_SEVERITIES: Tuple[str, ...] = ("error", "warning", "advice")


class PorterError(Exception):
    """Structured application error with code, severity, reason, notes, and fix suggestion."""

    def __init__(
        self,
        code: str,
        title: Optional[str] = None,
        reason: str = "",
        suggestion: Optional[str] = None,
        details: Optional[Dict[str, Any]] = None,
        severity: str = "error",
        notes: Optional[List[str]] = None,
    ) -> None:
        default_title, default_suggestion = ERROR_CATALOG.get(
            code, ERROR_CATALOG["E9000"]
        )
        self.code: str = code
        self.title: str = title or default_title
        self.reason: str = reason or self.title
        self.suggestion: str = suggestion or default_suggestion
        self.details: Dict[str, Any] = dict(details) if details else {}
        norm_sev = (severity or "error").strip().lower()
        self.severity: str = norm_sev if norm_sev in VALID_SEVERITIES else "error"
        self.notes: List[str] = [str(n) for n in notes] if notes else []
        super().__init__(f"[{self.code}] ({self.severity}) {self.title}: {self.reason}")

    def to_dict(self) -> Dict[str, Any]:
        return {
            "code": self.code,
            "severity": self.severity,
            "title": self.title,
            "reason": self.reason,
            "suggestion": self.suggestion,
            "notes": list(self.notes),
            "details": _json_safe(self.details),
        }

    def format_display(self) -> str:
        lines = [
            f"错误代码 / Error Code: {self.code} [{self.severity}]",
            f"问题 / Title: {self.title}",
            f"原因 / Reason: {self.reason}",
            f"建议 / Suggestion: {self.suggestion}",
        ]
        if self.notes:
            lines.append("备注 / Notes:")
            for note in self.notes:
                lines.append(f"  - {note}")
        if self.details:
            lines.append(
                f"详情 / Details: {json.dumps(_json_safe(self.details), ensure_ascii=False)}"
            )
        return "\n".join(lines)


def wrap_exception(
    exc: BaseException,
    default_code: str = "E9000",
    context: Optional[Dict[str, Any]] = None,
) -> PorterError:
    """Convert any exception into a structured PorterError without losing context."""
    if isinstance(exc, PorterError):
        if context:
            merged = dict(exc.details)
            merged.update(context)
            exc.details = merged
        return exc

    code = default_code
    msg = str(exc) or exc.__class__.__name__
    lower = msg.lower()
    if isinstance(exc, FileNotFoundError):
        if "adb" in lower:
            code = "E5001"
        elif "template" in lower or ".apk" in lower:
            code = "E4001"
        else:
            code = "E1001"
    elif isinstance(exc, PermissionError):
        code = "E3004"
    elif "encrypted" in lower and "xp3" in lower:
        code = "E2001"
    elif "unsupported engine" in lower:
        code = "E1002"
    elif "data.xp3" in lower and "not found" in lower:
        code = "E1003"

    details: Dict[str, Any] = {"exception_type": type(exc).__name__}
    if context:
        details.update(context)
    return PorterError(code=code, reason=msg, details=details)


def _json_safe(obj: Any) -> Any:
    """Recursively convert arbitrary objects/dataclasses into JSON-serializable structures."""
    if obj is None or isinstance(obj, (bool, int, float, str)):
        return obj
    if isinstance(obj, bytes):
        return obj.decode("utf-8", errors="replace")
    if hasattr(obj, "to_dict") and callable(obj.to_dict):
        return _json_safe(obj.to_dict())
    if dataclasses.is_dataclass(obj) and not isinstance(obj, type):
        return _json_safe(dataclasses.asdict(obj))
    if isinstance(obj, dict):
        return {str(k): _json_safe(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple, set)):
        return [_json_safe(v) for v in obj]
    return repr(obj)


def build_diagnostic_report(
    error: Optional[BaseException] = None,
    game_info: Any = None,
    device_info: Any = None,
    log_lines: Optional[List[str]] = None,
    extra: Optional[Dict[str, Any]] = None,
    source: str = "pc_porter",
    app_version: Optional[str] = None,
    max_log_lines: int = 200,
) -> Dict[str, Any]:
    """Build a structured JSON-ready diagnostic report for local saving or upload."""
    if app_version is None:
        try:
            from . import __version__ as pkg_version

            app_version = pkg_version
        except Exception:
            app_version = "0.1.0"

    report_id = uuid.uuid4().hex[:16]
    timestamp = datetime.now(timezone.utc).isoformat()

    error_payload: Dict[str, Any] = {}
    stack_trace = ""
    if error is not None:
        porter_err = wrap_exception(error)
        error_payload = porter_err.to_dict()
        error_payload["exception_type"] = type(error).__name__
        if error.__traceback__ is not None:
            stack_trace = "".join(
                traceback.format_exception(type(error), error, error.__traceback__)
            )
        else:
            stack_trace = "".join(traceback.format_exception_only(type(error), error))

    tail: List[str] = []
    if log_lines:
        tail = [str(line) for line in log_lines[-max_log_lines:]]

    return {
        "report_id": report_id,
        "timestamp": timestamp,
        "source": source,
        "app_version": app_version,
        "os": {
            "system": platform.system(),
            "release": platform.release(),
            "version": platform.version(),
            "machine": platform.machine(),
            "platform": platform.platform(),
        },
        "python": {
            "version": sys.version,
            "implementation": platform.python_implementation(),
            "executable": sys.executable,
        },
        "error": error_payload,
        "stack_trace": stack_trace,
        "game_info": _json_safe(game_info) if game_info is not None else None,
        "device_info": _json_safe(device_info) if device_info is not None else None,
        "log_tail": tail,
        "extra": _json_safe(extra) if extra else {},
    }


def save_diagnostic_report(report_dict: Dict[str, Any], path: str) -> str:
    """Write a diagnostic report dictionary to a UTF-8 JSON file on disk."""
    abs_path = os.path.abspath(path)
    parent = os.path.dirname(abs_path)
    if parent:
        os.makedirs(parent, exist_ok=True)
    with open(abs_path, "w", encoding="utf-8") as f:
        json.dump(_json_safe(report_dict), f, ensure_ascii=False, indent=2)
    return abs_path


def upload_error_report(
    server_url: str,
    report_dict: Dict[str, Any],
    timeout: float = 8.0,
) -> Dict[str, Any]:
    """Upload a diagnostic report dict to the crash server via HTTP POST.

    Never raises unhandled exceptions; always returns a structured status dict:
        {"ok": bool, "status_code": int | None, "report_id": str | None,
         "response": Any, "error": str | None, "endpoint": str}
    """
    base = (server_url or "").strip().rstrip("/")
    if not base:
        return {
            "ok": False,
            "status_code": None,
            "report_id": None,
            "response": None,
            "error": "Empty crash server URL",
            "endpoint": "",
        }
    if not base.startswith(("http://", "https://")):
        base = "http://" + base
    endpoint = base if base.endswith("/api/report") else f"{base}/api/report"

    try:
        payload = json.dumps(_json_safe(report_dict), ensure_ascii=False).encode("utf-8")
    except Exception as exc:
        return {
            "ok": False,
            "status_code": None,
            "report_id": None,
            "response": None,
            "error": f"Failed to serialize report: {exc}",
            "endpoint": endpoint,
        }

    req = urllib.request.Request(
        endpoint,
        data=payload,
        headers={
            "Content-Type": "application/json; charset=utf-8",
            "Accept": "application/json",
            "User-Agent": "Galaapk-Porter/0.1",
        },
        method="POST",
    )

    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            status_code = getattr(resp, "status", None) or resp.getcode()
            raw_body = resp.read().decode("utf-8", errors="replace")
            try:
                parsed: Any = json.loads(raw_body) if raw_body else {}
            except json.JSONDecodeError:
                parsed = raw_body
            ok = 200 <= int(status_code) < 300 and (
                not isinstance(parsed, dict) or parsed.get("ok", True) is not False
            )
            report_id = (
                parsed.get("report_id")
                if isinstance(parsed, dict)
                else report_dict.get("report_id")
            )
            return {
                "ok": bool(ok),
                "status_code": int(status_code),
                "report_id": report_id,
                "response": parsed,
                "error": None if ok else str(parsed),
                "endpoint": endpoint,
            }
    except urllib.error.HTTPError as exc:
        err_body = ""
        try:
            err_body = exc.read().decode("utf-8", errors="replace")
        except Exception:
            pass
        return {
            "ok": False,
            "status_code": exc.code,
            "report_id": None,
            "response": err_body or None,
            "error": f"HTTP {exc.code}: {exc.reason}",
            "endpoint": endpoint,
        }
    except urllib.error.URLError as exc:
        return {
            "ok": False,
            "status_code": None,
            "report_id": None,
            "response": None,
            "error": f"Connection failed: {exc.reason}",
            "endpoint": endpoint,
        }
    except Exception as exc:
        return {
            "ok": False,
            "status_code": None,
            "report_id": None,
            "response": None,
            "error": str(exc),
            "endpoint": endpoint,
        }
