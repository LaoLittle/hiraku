"""Recommend device settings for the Hiraku APK workflow."""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import Dict, List, Optional, Tuple

from .detector import engine_import_hint
from .pipeline import AnalysisResult, DeviceSummary


@dataclass(frozen=True)
class DevicePreset:
    """Curated real-world phone model / OS preset when ADB is not connected."""
    preset_id: str
    label: str
    short_label: str
    abis: Tuple[str, ...]
    orientation: str
    android_hint: str
    notes: Tuple[str, ...]


DEVICE_PRESETS: Tuple[DevicePreset, ...] = (
    DevicePreset(
        preset_id="auto_mobile",
        label="通用手机端兼容（默认 · 隐形稳定优先）",
        short_label="通用手机兼容",
        abis=("arm64-v8a",),
        orientation="sensorLandscape",
        android_hint="Android 10–16 通用",
        notes=("默认 64 位 arm64-v8a + 锁定横屏，兼容主流安卓手机且体积精简",),
    ),
    DevicePreset(
        preset_id="xiaomi_hyperos",
        label="小米 / 红米 HyperOS（Xiaomi 14/15 · Redmi K70/K80 · Android 15/16 纯64位）",
        short_label="小米/红米 HyperOS",
        abis=("arm64-v8a",),
        orientation="sensorLandscape",
        android_hint="Android 15/16 纯 64 位",
        notes=("纯 64 位 arm64-v8a（禁用 32 位库避免安装失败），横屏全屏沉浸",),
    ),
    DevicePreset(
        preset_id="huawei_harmony",
        label="华为 / 荣耀 HarmonyOS / MagicOS（Mate 60/70 · Pura · Magic）",
        short_label="华为/荣耀",
        abis=("arm64-v8a",),
        orientation="sensorLandscape",
        android_hint="HarmonyOS / Android 12–15",
        notes=("arm64-v8a 原生架构 + 独立签名，安装时允许外部来源即可运行",),
    ),
    DevicePreset(
        preset_id="oppo_vivo",
        label="一加 / OPPO / vivo / iQOO（ColorOS / OriginOS · Android 14–16）",
        short_label="OPPO/vivo/一加",
        abis=("arm64-v8a",),
        orientation="sensorLandscape",
        android_hint="Android 14–16 64 位",
        notes=("arm64-v8a + 锁定横屏，适配高刷全面屏触控映射",),
    ),
    DevicePreset(
        preset_id="samsung_pixel",
        label="三星 Galaxy / Google Pixel（One UI / 原生 Android 15–16）",
        short_label="三星/Pixel",
        abis=("arm64-v8a",),
        orientation="sensorLandscape",
        android_hint="Android 15/16 严格沙盒",
        notes=("纯 64 位 arm64-v8a，遵循 Android 15+ 严格分区存储规范",),
    ),
    DevicePreset(
        preset_id="tablet_fold",
        label="安卓平板 / 折叠屏大屏（小米平板 / 华为平板 / 折叠屏）",
        short_label="平板/折叠屏",
        abis=("arm64-v8a",),
        orientation="auto",
        android_hint="大屏自适应方向",
        notes=("arm64-v8a + 自由自适应横竖屏，适合大屏/分屏游玩",),
    ),
)

DEVICE_PRESET_MAP: Dict[str, DevicePreset] = {p.preset_id: p for p in DEVICE_PRESETS}


@dataclass
class SmartPlan:
    """Computed one-click conversion plan for Simple Mode."""
    recommended_mode: str
    mode_display_name: str
    action_button_text: str
    quick_formats: List[Tuple[str, str]]  # [(mode_key, short_pill_label), ...]
    abis: List[str]
    orientation: str
    control_preset: str
    lossless_quality: bool
    script_encoding: str
    device_source_badge: str
    device_summary_text: str
    stability_badges: List[str] = field(default_factory=list)
    reason_lines: List[str] = field(default_factory=list)
    risk_level: str = "safe"  # "safe" | "caution" | "manual"
    auto_mode: str = "unsupported"
    selected_mode: str = "auto"
    available_modes: List[str] = field(default_factory=list)


FORMAT_PILL_LABELS = {"apk": "Hiraku APK"}


def compute_smart_plan(
    analysis: Optional[AnalysisResult],
    connected_device: Optional[DeviceSummary] = None,
    preset_id: str = "auto_mobile",
    user_format_override: Optional[str] = None,
) -> SmartPlan:
    """Compute a rock-solid, mobile-first conversion plan.

    If a live ADB device is connected, its detected specs override the static preset
    ("新推荐"). Otherwise, the chosen phone model preset is applied.
    """
    # 1. Resolve target device profile (ADB live probe > specific model preset)
    if connected_device is not None:
        abis = list(connected_device.recommended_abis or ["arm64-v8a"])
        orientation = connected_device.recommended_orientation or "sensorLandscape"
        device_source_badge = "📱 ADB 实时新推荐"
        ram_str = f" · {connected_device.ram_mb / 1024:.1f}GB RAM" if connected_device.ram_mb > 0 else ""
        device_summary_text = (
            f"已连接 {connected_device.model}（Android {connected_device.android_version} / "
            f"API {connected_device.api_level} · {'/'.join(connected_device.abis or abis)}{ram_str}）"
        )
    else:
        preset = DEVICE_PRESET_MAP.get(preset_id, DEVICE_PRESETS[0])
        abis = list(preset.abis)
        orientation = preset.orientation
        device_source_badge = "📱 型号预设推荐" if preset.preset_id != "auto_mobile" else "📱 通用手机兼容"
        device_summary_text = f"{preset.short_label}（{preset.android_hint} · {'/'.join(abis)}）"

    # The upstream release provides one ABI regardless of device preference.
    abi_supported = not connected_device or not connected_device.abis or "arm64-v8a" in connected_device.abis
    api_supported = not connected_device or not connected_device.api_level or connected_device.api_level >= 30
    available = bool(analysis and analysis.recommended_mode == "apk" and abi_supported and api_supported)
    reasons = []
    if not analysis:
        reasons.append("导入视觉小说目录后开始分析。")
    elif analysis.game_info.engine.startswith("RPG Maker"):
        reasons.append("RPG 转换暂缓。")
    elif analysis.recommended_mode != "apk":
        reasons.append(engine_import_hint(analysis.game_info))
    elif not (abi_supported and api_supported):
        reasons.append("Hiraku APK 需要 ARM64 与 Android 11 或更新版本。")
    else:
        reasons.append("首版生成首个有对话的场景预览。")
    return SmartPlan(
        recommended_mode="apk" if available or not analysis else "unsupported",
        mode_display_name="Hiraku APK",
        action_button_text="生成 Hiraku APK" if available else "当前无法转换" if analysis else "请先导入游戏目录",
        quick_formats=list(FORMAT_PILL_LABELS.items()),
        abis=["arm64-v8a"],
        orientation=orientation,
        control_preset="standard",
        lossless_quality=True,
        script_encoding="",
        device_source_badge=device_source_badge,
        device_summary_text=device_summary_text,
        reason_lines=reasons,
        risk_level="caution" if analysis else "safe",
        auto_mode="apk" if available else "unsupported",
        selected_mode="apk",
        available_modes=["apk"] if available else [],
    )
