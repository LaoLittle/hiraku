"""ADB Android device probe and recommended build profile calculator."""
from __future__ import annotations

import dataclasses
import os
import re
import shutil
import subprocess
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Tuple

from .errors import PorterError


@dataclass
class DeviceInfo:
    """Plain-data snapshot of a connected Android device."""

    serial: str
    state: str = "device"
    model: str = ""
    manufacturer: str = ""
    brand: str = ""
    android_release: str = ""
    sdk_int: int = 0
    abilist: List[str] = field(default_factory=list)
    screen_width: int = 0
    screen_height: int = 0
    total_ram_mb: int = 0
    raw_props: Dict[str, str] = field(default_factory=dict)
    page_size: int = 0

    @property
    def display_name(self) -> str:
        parts = [p for p in (self.manufacturer, self.model) if p]
        if parts:
            name = " ".join(parts)
            # Avoid "Xiaomi Xiaomi 14" duplication
            if (
                self.manufacturer
                and self.model
                and self.model.lower().startswith(self.manufacturer.lower())
            ):
                name = self.model
            return f"{name} ({self.serial})"
        return self.serial

    @property
    def resolution_str(self) -> str:
        if self.screen_width > 0 and self.screen_height > 0:
            return f"{self.screen_width}x{self.screen_height}"
        return "unknown"

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


@dataclass
class RecommendedProfile:
    """Plain-data build recommendations derived from DeviceInfo (all fields overridable)."""

    abis: List[str] = field(default_factory=lambda: ["arm64-v8a"])
    primary_abi: str = "arm64-v8a"
    is_64bit_only: bool = False
    orientation: str = "sensorLandscape"
    runtime_recommendation: str = "krkrsdl2 (arm64-v8a standalone APK)"
    target_sdk_notes: List[str] = field(default_factory=list)
    control_preset: str = "standard"
    keep_original_quality: bool = True
    notes: List[str] = field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


def find_adb(adb_path: Optional[str] = None) -> Optional[str]:
    """Locate adb executable from explicit path, PATH, or common Windows SDK locations."""
    if adb_path:
        if os.path.isfile(adb_path):
            return adb_path
        found = shutil.which(adb_path)
        if found:
            return found
        return None

    found = shutil.which("adb")
    if found:
        return found

    candidates = [
        os.path.expandvars(r"%LOCALAPPDATA%\Android\Sdk\platform-tools\adb.exe"),
        os.path.expandvars(r"%ANDROID_HOME%\platform-tools\adb.exe"),
        os.path.expandvars(r"%ANDROID_SDK_ROOT%\platform-tools\adb.exe"),
        r"C:\platform-tools\adb.exe",
    ]
    for path in candidates:
        if path and os.path.isfile(path):
            return path
    return None


def _run_adb(
    args: List[str],
    adb_path: Optional[str] = None,
    timeout: float = 8.0,
) -> subprocess.CompletedProcess[str]:
    exe = find_adb(adb_path)
    if not exe:
        raise PorterError(
            code="E5001",
            reason="ADB executable was not found in PATH or standard Android SDK directories.",
            details={"requested_adb": adb_path},
        )
    creationflags = 0
    if os.name == "nt":
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        return subprocess.run(
            [exe, *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            creationflags=creationflags,
        )
    except subprocess.TimeoutExpired as exc:
        raise PorterError(
            code="E5003",
            reason=f"ADB command timed out after {timeout}s: adb {' '.join(args)}",
            details={"args": args, "timeout": timeout},
        ) from exc
    except OSError as exc:
        raise PorterError(
            code="E5001",
            reason=f"Failed to execute ADB ({exe}): {exc}",
            details={"adb_path": exe},
        ) from exc


def parse_adb_devices_output(output: str) -> List[Dict[str, str]]:
    """Parse `adb devices -l` stdout into a list of device dicts."""
    devices: List[Dict[str, str]] = []
    for raw_line in (output or "").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("List of devices") or line.startswith("*"):
            continue
        parts = line.split()
        if len(parts) < 2:
            continue
        entry: Dict[str, str] = {"serial": parts[0], "state": parts[1]}
        for tok in parts[2:]:
            if ":" in tok:
                k, v = tok.split(":", 1)
                entry[k] = v
        devices.append(entry)
    return devices


def parse_wm_size(output: str) -> Tuple[int, int]:
    """Parse `wm size` output, preferring Override size over Physical size."""
    override = re.search(r"Override\s+size:\s*(\d+)\s*x\s*(\d+)", output or "", re.I)
    if override:
        return int(override.group(1)), int(override.group(2))
    physical = re.search(r"Physical\s+size:\s*(\d+)\s*x\s*(\d+)", output or "", re.I)
    if physical:
        return int(physical.group(1)), int(physical.group(2))
    generic = re.search(r"(\d{3,5})\s*x\s*(\d{3,5})", output or "")
    if generic:
        return int(generic.group(1)), int(generic.group(2))
    return 0, 0


def parse_meminfo_total_mb(output: str) -> int:
    """Parse MemTotal from /proc/meminfo into megabytes (rounded)."""
    m = re.search(r"MemTotal:\s*(\d+)\s*kB", output or "", re.I)
    if not m:
        return 0
    kb = int(m.group(1))
    return max(1, round(kb / 1024))


def list_devices(
    adb_path: Optional[str] = None, timeout: float = 5.0
) -> List[Dict[str, str]]:
    """Return connected ADB devices from `adb devices -l`."""
    proc = _run_adb(["devices", "-l"], adb_path=adb_path, timeout=timeout)
    if proc.returncode != 0:
        raise PorterError(
            code="E5003",
            reason=f"adb devices failed (exit {proc.returncode}): {proc.stderr.strip()}",
        )
    return parse_adb_devices_output(proc.stdout)


def probe_device(
    serial: Optional[str] = None,
    adb_path: Optional[str] = None,
    timeout: float = 8.0,
) -> DeviceInfo:
    """Query an Android device over ADB for hardware, OS, ABI, resolution, and RAM."""
    devices = list_devices(adb_path=adb_path, timeout=timeout)
    if not devices:
        raise PorterError(
            code="E5002",
            reason="No Android devices found via ADB.",
        )

    target: Optional[Dict[str, str]] = None
    if serial:
        for d in devices:
            if d["serial"] == serial:
                target = d
                break
        if target is None:
            raise PorterError(
                code="E5002",
                reason=f"Requested device '{serial}' is not connected.",
                details={"available": [d["serial"] for d in devices]},
            )
    else:
        # Prefer first online device
        target = next((d for d in devices if d["state"] == "device"), devices[0])

    if target["state"] != "device":
        raise PorterError(
            code="E5002",
            reason=f"Device '{target['serial']}' is in state '{target['state']}' (not ready).",
            details={"serial": target["serial"], "state": target["state"]},
        )

    dev_serial = target["serial"]

    # Single shell call for low latency
    shell_cmd = (
        'echo "MODEL=$(getprop ro.product.model)"; '
        'echo "MANUFACTURER=$(getprop ro.product.manufacturer)"; '
        'echo "BRAND=$(getprop ro.product.brand)"; '
        'echo "RELEASE=$(getprop ro.build.version.release)"; '
        'echo "SDK=$(getprop ro.build.version.sdk)"; '
        'echo "ABILIST=$(getprop ro.product.cpu.abilist)"; '
        'echo "ABI=$(getprop ro.product.cpu.abi)"; '
        'echo "PAGE_SIZE=$(getconf PAGE_SIZE 2>/dev/null)"; '
        'echo "---WM_SIZE---"; wm size 2>/dev/null; '
        'echo "---MEMINFO---"; head -n 3 /proc/meminfo 2>/dev/null'
    )
    proc = _run_adb(
        ["-s", dev_serial, "shell", shell_cmd],
        adb_path=adb_path,
        timeout=timeout,
    )
    if proc.returncode != 0:
        raise PorterError(
            code="E5003",
            reason=f"Failed to query device '{dev_serial}': {proc.stderr.strip()}",
            details={"serial": dev_serial},
        )

    return parse_probe_shell_output(dev_serial, proc.stdout)


def parse_probe_shell_output(serial: str, stdout: str) -> DeviceInfo:
    """Parse combined shell output from probe_device() into a DeviceInfo."""
    props: Dict[str, str] = {}
    wm_lines: List[str] = []
    mem_lines: List[str] = []
    section = "props"

    for raw_line in (stdout or "").splitlines():
        line = raw_line.strip()
        if line == "---WM_SIZE---":
            section = "wm"
            continue
        if line == "---MEMINFO---":
            section = "mem"
            continue
        if section == "props" and "=" in line:
            k, v = line.split("=", 1)
            props[k.strip()] = v.strip()
        elif section == "wm":
            wm_lines.append(line)
        elif section == "mem":
            mem_lines.append(line)

    abilist_raw = props.get("ABILIST") or props.get("ABI") or ""
    abilist = [a.strip() for a in abilist_raw.split(",") if a.strip()]

    try:
        sdk_int = int(props.get("SDK", "0") or 0)
    except ValueError:
        sdk_int = 0

    w, h = parse_wm_size("\n".join(wm_lines))
    ram_mb = parse_meminfo_total_mb("\n".join(mem_lines))

    return DeviceInfo(
        serial=serial,
        state="device",
        model=props.get("MODEL", ""),
        manufacturer=props.get("MANUFACTURER", ""),
        brand=props.get("BRAND", ""),
        android_release=props.get("RELEASE", ""),
        sdk_int=sdk_int,
        abilist=abilist,
        screen_width=w,
        screen_height=h,
        total_ram_mb=ram_mb,
        raw_props=props,
        page_size=int(props["PAGE_SIZE"]) if props.get("PAGE_SIZE", "").isdecimal() else 0,
    )


def compute_recommended_profile(device: DeviceInfo) -> RecommendedProfile:
    """Compute recommended build/runtime settings from a DeviceInfo snapshot."""
    abilist = list(device.abilist)
    has_arm64 = "arm64-v8a" in abilist
    has_arm32 = "armeabi-v7a" in abilist
    has_x86_64 = "x86_64" in abilist
    is_64bit_only = (has_arm64 or has_x86_64) and not has_arm32 and "x86" not in abilist

    if has_arm64:
        abis = ["arm64-v8a"]
        primary_abi = "arm64-v8a"
    elif has_arm32:
        abis = ["armeabi-v7a"]
        primary_abi = "armeabi-v7a"
    elif has_x86_64:
        abis = ["x86_64"]
        primary_abi = "x86_64"
    elif abilist:
        abis = [abilist[0]]
        primary_abi = abilist[0]
    else:
        abis = ["arm64-v8a"]
        primary_abi = "arm64-v8a"

    target_sdk_notes: List[str] = []
    notes: List[str] = []

    if is_64bit_only:
        target_sdk_notes.append(
            "64-bit-only device (no 32-bit armeabi-v7a): APK must include arm64-v8a native libraries."
        )
    if device.sdk_int >= 35:
        target_sdk_notes.append(
            f"Android {device.android_release or '15+'} (API {device.sdk_int}): "
            "APK Signature Scheme v2+ and targetSdk >= 24. 16KB native alignment applies on 16KB-page devices."
        )
    elif device.sdk_int >= 34:
        target_sdk_notes.append(
            f"Android {device.android_release or '14'} (API {device.sdk_int}): "
            "blocks installing APKs with targetSdk < 23; APK v2 signing required."
        )
    elif device.sdk_int >= 30:
        target_sdk_notes.append(
            f"Android {device.android_release or '11+'} (API {device.sdk_int}): "
            "scoped storage active; standalone APK with embedded assets avoids external storage permission issues."
        )

    if device.page_size:
        notes.append(f"Kernel memory page size: {device.page_size // 1024} KiB.")
    if device.page_size >= 16384:
        target_sdk_notes.append("A 16 KiB device needs compatible native ELF libraries as well as ZIP alignment.")

    if has_arm64:
        runtime_rec = "krkrsdl2 (arm64-v8a standalone APK)"
        if is_64bit_only:
            notes.append(
                "32-bit-only legacy Kirikiroid2 builds cannot install on this device; use 64-bit arm64-v8a runtime or Tyranor 64-bit."
            )
    elif has_arm32:
        runtime_rec = "krkrsdl2 (armeabi-v7a) or Kirikiroid2"
    else:
        runtime_rec = f"krkrsdl2 ({primary_abi})"

    if 0 < device.total_ram_mb < 3072:
        notes.append(
            f"Device RAM is {device.total_ram_mb} MB (< 3 GB): close background apps before running large XP3 games."
        )

    if device.screen_width > 0 and device.screen_height > 0:
        long_edge = max(device.screen_width, device.screen_height)
        short_edge = min(device.screen_width, device.screen_height)
        notes.append(
            f"Display {long_edge}x{short_edge} (landscape): locking sensorLandscape prevents SDL2 tilt flicker."
        )

    return RecommendedProfile(
        abis=abis,
        primary_abi=primary_abi,
        is_64bit_only=is_64bit_only,
        orientation="sensorLandscape",
        runtime_recommendation=runtime_rec,
        target_sdk_notes=target_sdk_notes,
        control_preset="standard",
        keep_original_quality=True,
        notes=notes,
    )


def probe_all_devices(
    adb_path: Optional[str] = None, timeout: float = 8.0
) -> List[Tuple[DeviceInfo, RecommendedProfile]]:
    """Probe all currently connected online Android devices and compute recommendations."""
    devices = list_devices(adb_path=adb_path, timeout=timeout)
    results: List[Tuple[DeviceInfo, RecommendedProfile]] = []
    for d in devices:
        if d.get("state") == "device":
            info = probe_device(serial=d["serial"], adb_path=adb_path, timeout=timeout)
            results.append((info, compute_recommended_profile(info)))
    return results
