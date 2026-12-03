"""Deep analyzer for KrkrZ Hxv4, E-mote/PSB, and >2 GiB RPG/SLG games.

Read-only diagnostic and planning module verified against Sickly Days
(``f:\\gal\\病弱妹``) and other large KiriKiriZ titles. Produces a structured
``LargeGameCompatibilityPlan`` (aliased as ``SicklyDaysPlan``) containing:

- Exact compatibility blockers (Hxv4 encryption, E-mote/PSB Win32 plugins, >2 GiB APK limit)
- Backup archive (``.rar``/``.zip``/``.7z``) vs true game size breakdown
- ``.sig`` RSA signature and ``version.dll`` / KirikiriTools hook detection
- Read-only RPG save state extraction from KiriKiri ``.ksd`` files
  (``datasc.ksd`` / ``datasu.ksd`` -> ``tier``, ``curhp``, ``maxhp``, ``daysleft``,
  ``happiness``, ``rpgview``, fonts, CG/scene progress)
- Step-by-step PC preprocessing instructions
- Ready-to-use ``rpg_slg`` touch-mapping ``galaapk_config.tjs`` generator
"""
from __future__ import annotations

import dataclasses
import json
import os
import re
import struct
import zlib
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Tuple

from .detector import (
    APK_SIZE_WARNING_BYTES,
    CRITICAL_PLUGINS,
    GameInfo,
    Xp3Info,
    detect_game,
)

# KSD serialized TJS2 header: \xfe\xfe\x02\xff\xfe + <QQ(comp_size, orig_size) + zlib(utf-16-le)
KSD_ZLIB_MAGIC = b"\xfe\xfe\x02\xff\xfe"
KSD_PLAIN_MAGIC = b"\xfe\xfe\x01\xff\xfe"

EMOTE_PSB_PLUGINS = frozenset({"emoteplayer.dll", "psbfile.dll", "psd.dll"})
AUDIO_PLUGINS = frozenset({"wuopus.dll", "wuvorbis.dll", "wutcwf.dll", "wumsadp.dll"})
SCRIPT_VIDEO_PLUGINS = frozenset({"kagparserex.dll", "alphamovie.dll", "krmovie.dll"})

# RPG state fields of interest in Sickly Days / KiriKiri RPG save files
RPG_STATE_KEYS = ("tier", "curhp", "maxhp", "daysleft", "happiness", "rpgview")


@dataclass
class CompatibilityBlocker:
    """Single actionable compatibility blocker or major warning."""

    code: str
    category: str  # "hxv4", "emote_psb", "size_limit", "win32_plugin", "signature"
    severity: str  # "blocker", "warning", "info"
    title: str
    summary: str
    affected_items: List[str] = field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


@dataclass
class RpgSlotSnapshot:
    """Extracted RPG state values from a single save slot or system record."""

    source_file: str
    tier: Optional[int] = None
    curhp: Optional[int] = None
    maxhp: Optional[int] = None
    daysleft: Optional[int] = None
    happiness: Optional[int] = None
    rpgview: Optional[int] = None

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


@dataclass
class RpgSaveMetadata:
    """Read-only metadata parsed from KiriKiri .ksd save files."""

    save_files: List[str] = field(default_factory=list)
    is_rpg_detected: bool = False
    tier: Optional[int] = None
    curhp: Optional[int] = None
    maxhp: Optional[int] = None
    daysleft: Optional[int] = None
    happiness: Optional[int] = None
    rpgview: Optional[int] = None
    slot_snapshots: List[RpgSlotSnapshot] = field(default_factory=list)
    preferred_fonts: List[str] = field(default_factory=list)
    window_width: Optional[int] = None
    window_height: Optional[int] = None
    cg_unlocked_count: int = 0
    scenes_read_count: int = 0
    raw_key_counts: Dict[str, int] = field(default_factory=dict)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "save_files": list(self.save_files),
            "is_rpg_detected": self.is_rpg_detected,
            "tier": self.tier,
            "curhp": self.curhp,
            "maxhp": self.maxhp,
            "daysleft": self.daysleft,
            "happiness": self.happiness,
            "rpgview": self.rpgview,
            "slot_snapshots": [s.to_dict() for s in self.slot_snapshots],
            "preferred_fonts": list(self.preferred_fonts),
            "window_width": self.window_width,
            "window_height": self.window_height,
            "cg_unlocked_count": self.cg_unlocked_count,
            "scenes_read_count": self.scenes_read_count,
            "raw_key_counts": dict(self.raw_key_counts),
        }


@dataclass
class PreprocessingStep:
    """Single step in the PC preprocessing workflow."""

    step: int
    title: str
    action: str
    tools: List[str] = field(default_factory=list)
    notes: str = ""

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


@dataclass
class LargeGameCompatibilityPlan:
    """Comprehensive compatibility plan for Hxv4 / E-mote / >2 GiB KrkrZ games."""

    game_name: str
    root_dir: str
    engine: str
    total_game_bytes: int
    backup_archive_bytes: int
    backup_archives: List[str] = field(default_factory=list)
    exceeds_single_apk_limit: bool = False
    hxv4_archives: List[str] = field(default_factory=list)
    encrypted_archives: List[str] = field(default_factory=list)
    plain_archives: List[str] = field(default_factory=list)
    sig_files: List[str] = field(default_factory=list)
    has_version_dll_hook: bool = False
    has_steam_bridge: bool = False
    cf_config: Dict[str, str] = field(default_factory=dict)
    win32_plugins: List[str] = field(default_factory=list)
    blocker_plugins: List[str] = field(default_factory=list)
    warning_plugins: List[str] = field(default_factory=list)
    has_emote_psb: bool = False
    rpg_state: RpgSaveMetadata = field(default_factory=RpgSaveMetadata)
    blockers: List[CompatibilityBlocker] = field(default_factory=list)
    pc_preprocessing_steps: List[PreprocessingStep] = field(default_factory=list)
    recommended_strategy: str = "external_data_apk"
    config_tjs: str = ""

    @property
    def total_game_gib(self) -> float:
        return self.total_game_bytes / (1024 ** 3)

    @property
    def backup_archive_gib(self) -> float:
        return self.backup_archive_bytes / (1024 ** 3)

    @property
    def has_hxv4(self) -> bool:
        return len(self.hxv4_archives) > 0

    def to_dict(self) -> Dict[str, Any]:
        return {
            "game_name": self.game_name,
            "root_dir": self.root_dir,
            "engine": self.engine,
            "total_game_bytes": self.total_game_bytes,
            "total_game_gib": round(self.total_game_gib, 3),
            "backup_archive_bytes": self.backup_archive_bytes,
            "backup_archive_gib": round(self.backup_archive_gib, 3),
            "backup_archives": list(self.backup_archives),
            "exceeds_single_apk_limit": self.exceeds_single_apk_limit,
            "has_hxv4": self.has_hxv4,
            "hxv4_archives": list(self.hxv4_archives),
            "encrypted_archives": list(self.encrypted_archives),
            "plain_archives": list(self.plain_archives),
            "sig_files": list(self.sig_files),
            "has_version_dll_hook": self.has_version_dll_hook,
            "has_steam_bridge": self.has_steam_bridge,
            "cf_config": dict(self.cf_config),
            "win32_plugins": list(self.win32_plugins),
            "blocker_plugins": list(self.blocker_plugins),
            "warning_plugins": list(self.warning_plugins),
            "has_emote_psb": self.has_emote_psb,
            "rpg_state": self.rpg_state.to_dict(),
            "blockers": [b.to_dict() for b in self.blockers],
            "pc_preprocessing_steps": [s.to_dict() for s in self.pc_preprocessing_steps],
            "recommended_strategy": self.recommended_strategy,
            "config_tjs": self.config_tjs,
        }

    def format_report(self) -> str:
        """Render a concise Markdown compatibility report."""
        lines: List[str] = [
            f"# Compatibility Plan: {self.game_name}",
            "",
            f"- **Engine**: {self.engine}",
            f"- **True Game Size**: {self.total_game_gib:.2f} GiB ({self.total_game_bytes:,} bytes)",
            f"- **Excluded Backup Archives**: {self.backup_archive_gib:.2f} GiB ({len(self.backup_archives)} file(s))",
            f"- **Recommended Strategy**: `{self.recommended_strategy}`",
            f"- **Hxv4 Archives**: {len(self.hxv4_archives)} ({', '.join(self.hxv4_archives) or 'none'})",
            f"- **RSA `.sig` Files**: {len(self.sig_files)} | **`version.dll` Hook**: {self.has_version_dll_hook}",
            f"- **E-mote / PSB Detected**: {self.has_emote_psb} ({', '.join(self.blocker_plugins) or 'none'})",
            f"- **RPG/SLG State Detected**: {self.rpg_state.is_rpg_detected}",
            "",
            "## Blockers & Warnings",
        ]
        for b in self.blockers:
            lines.append(f"- **[{b.code}] ({b.severity.upper()}) {b.title}**: {b.summary}")
        lines.append("")
        lines.append("## PC Preprocessing Steps")
        for s in self.pc_preprocessing_steps:
            tools_str = f" _({', '.join(s.tools)})_" if s.tools else ""
            lines.append(f"{s.step}. **{s.title}**{tools_str}: {s.action}")
            if s.notes:
                lines.append(f"   - {s.notes}")
        return "\n".join(lines) + "\n"


# Public alias requested for Sickly Days workflows
SicklyDaysPlan = LargeGameCompatibilityPlan


def _tjs_escape(value: str) -> str:
    return (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\r", "\\r")
        .replace("\n", "\\n")
    )


def _tjs_literal(value: Any) -> str:
    if value is None:
        return "void"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return str(value)
    if isinstance(value, str):
        return f'"{_tjs_escape(value)}"'
    return f'"{_tjs_escape(json.dumps(value, ensure_ascii=False))}"'


def _decode_cf_value(raw_val: str) -> str:
    """Decode KiriKiri .cf \\xNN hex-escaped ASCII strings safely."""
    def _repl(match: re.Match[str]) -> str:
        try:
            return chr(int(match.group(1), 16))
        except ValueError:
            return match.group(0)

    return re.sub(r"\\x([0-9a-fA-F]{2})", _repl, raw_val)


def _parse_cf_files(root_dir: str) -> Dict[str, str]:
    """Parse top-level KiriKiri .cf files (e.g. sickly_days.cf) read-only."""
    result: Dict[str, str] = {}
    try:
        entries = sorted(os.listdir(root_dir))
    except OSError:
        return result

    for fn in entries:
        if not fn.lower().endswith(".cf"):
            continue
        fp = os.path.join(root_dir, fn)
        if not os.path.isfile(fp):
            continue
        try:
            with open(fp, "rb") as f:
                raw = f.read(65536)
            text = raw.decode("utf-8", errors="replace")
            for line in text.splitlines():
                line = line.strip()
                if not line or line.startswith(";") or "=" not in line:
                    continue
                k, v = line.split("=", 1)
                k = k.strip()
                v = v.strip().strip('"')
                if k:
                    result[k] = _decode_cf_value(v)
        except OSError:
            continue
    return result


def read_ksd_text(ksd_path: str, max_bytes: int = 4 * 1024 * 1024) -> Optional[str]:
    """Safely read and decode a KiriKiri .ksd save file (read-only).

    Supports:
    - KiriKiri zlib-compressed UTF-16-LE KSD (``\\xfe\\xfe\\x02\\xff\\xfe``)
    - Plain UTF-16-LE KSD with BOM (``\\xff\\xfe``)
    - Plain UTF-8/Shift-JIS fallback
    """
    try:
        if not os.path.isfile(ksd_path):
            return None
        with open(ksd_path, "rb") as f:
            raw = f.read(max_bytes)
    except OSError:
        return None

    if not raw:
        return None

    if raw.startswith(KSD_ZLIB_MAGIC) and len(raw) >= 21:
        comp_size, _orig_size = struct.unpack("<QQ", raw[5:21])
        comp_payload = raw[21 : 21 + comp_size]
        try:
            decompressed = zlib.decompress(comp_payload)
            return decompressed.decode("utf-16-le", errors="replace")
        except zlib.error:
            return None

    if raw.startswith(KSD_PLAIN_MAGIC):
        # Mode 1 KSD is obfuscated UTF-16-LE; do not fail if unreadable
        return None

    if raw.startswith(b"\xff\xfe"):
        return raw[2:].decode("utf-16-le", errors="replace")

    if raw.startswith(b"\xef\xbb\xbf"):
        return raw[3:].decode("utf-8", errors="replace")

    return raw.decode("utf-8", errors="replace")


def _parse_int_matches(text: str, key: str) -> List[int]:
    pat = re.compile(rf'"{re.escape(key)}"\s*=>\s*(-?\d+)', re.IGNORECASE)
    vals: List[int] = []
    for m in pat.finditer(text):
        try:
            vals.append(int(m.group(1)))
        except ValueError:
            continue
    return vals


def extract_rpg_save_metadata(game_dir: str) -> RpgSaveMetadata:
    """Scan save directories (e.g. ``0/remote/datasc.ksd``, ``datasu.ksd``) read-only
    and extract RPG state metadata without modifying any files.
    """
    root_dir = os.path.abspath(game_dir)
    meta = RpgSaveMetadata()
    ksd_paths: List[Tuple[str, str]] = []

    for dp, _dns, fns in os.walk(root_dir):
        rel_dir = os.path.relpath(dp, root_dir)
        for fn in sorted(fns):
            low = fn.lower()
            if not low.endswith(".ksd"):
                continue
            # Skip backup tilde copies when primary exists unless needed
            if low.endswith("~.ksd"):
                continue
            fp = os.path.join(dp, fn)
            rel_file = fn if rel_dir == "." else os.path.join(rel_dir, fn).replace("\\", "/")
            ksd_paths.append((rel_file, fp))

    if not ksd_paths:
        return meta

    seen_fonts: List[str] = []
    key_values: Dict[str, List[int]] = {k: [] for k in RPG_STATE_KEYS}

    for rel_file, fp in ksd_paths:
        text = read_ksd_text(fp)
        if text is None:
            continue
        meta.save_files.append(rel_file)

        # Extract RPG state values
        local_vals: Dict[str, List[int]] = {}
        for k in RPG_STATE_KEYS:
            vals = _parse_int_matches(text, k)
            if vals:
                local_vals[k] = vals
                key_values[k].extend(vals)

        if local_vals:
            max_slots = max(len(v) for v in local_vals.values())
            for idx in range(min(max_slots, 20)):
                snap = RpgSlotSnapshot(
                    source_file=rel_file,
                    tier=local_vals.get("tier", [None] * (idx + 1))[idx]
                    if idx < len(local_vals.get("tier", []))
                    else None,
                    curhp=local_vals.get("curhp", [None] * (idx + 1))[idx]
                    if idx < len(local_vals.get("curhp", []))
                    else None,
                    maxhp=local_vals.get("maxhp", [None] * (idx + 1))[idx]
                    if idx < len(local_vals.get("maxhp", []))
                    else None,
                    daysleft=local_vals.get("daysleft", [None] * (idx + 1))[idx]
                    if idx < len(local_vals.get("daysleft", []))
                    else None,
                    happiness=local_vals.get("happiness", [None] * (idx + 1))[idx]
                    if idx < len(local_vals.get("happiness", []))
                    else None,
                    rpgview=local_vals.get("rpgview", [None] * (idx + 1))[idx]
                    if idx < len(local_vals.get("rpgview", []))
                    else None,
                )
                meta.slot_snapshots.append(snap)

        # Extract preferred fonts (langUserFontFace*)
        for m in re.finditer(r'"langUserFontFace\d*"\s*=>\s*"([^"]+)"', text):
            font_name = m.group(1).strip()
            if font_name and not font_name.startswith("%") and font_name not in seen_fonts:
                seen_fonts.append(font_name)

        # Extract window dimensions
        if meta.window_width is None:
            ws = _parse_int_matches(text, "windowWidth")
            if ws:
                meta.window_width = ws[0]
        if meta.window_height is None:
            hs = _parse_int_matches(text, "windowHeight")
            if hs:
                meta.window_height = hs[0]

        # Extract CG unlocks & read scenes from datasu.ksd
        cg_matches = re.findall(r'"cg_[^"]+"\s*=>\s*1\b', text)
        meta.cg_unlocked_count += len(cg_matches)

        scene_matches = re.findall(r'"[^"]+\.txt\*[^"]+"\s*=>\s*\d+', text)
        meta.scenes_read_count += len(scene_matches)

    meta.preferred_fonts = seen_fonts
    for k, vals in key_values.items():
        if vals:
            meta.raw_key_counts[k] = len(vals)

    # Pick primary summary values (first non-zero/active slot if available, else first)
    def _pick_primary(k: str) -> Optional[int]:
        vals = key_values.get(k, [])
        if not vals:
            return None
        for v in vals:
            if v > 0:
                return v
        return vals[0]

    meta.tier = _pick_primary("tier")
    meta.curhp = _pick_primary("curhp")
    meta.maxhp = _pick_primary("maxhp")
    meta.daysleft = _pick_primary("daysleft")
    meta.happiness = _pick_primary("happiness")
    meta.rpgview = _pick_primary("rpgview")

    meta.is_rpg_detected = any(
        getattr(meta, k) is not None for k in RPG_STATE_KEYS
    )
    return meta


def generate_rpg_slg_config_tjs(
    *,
    font_face: str = "",
    right_click_gesture: str = "back_and_two_finger",
    crash_server_url: str = "http://127.0.0.1:18765",
    quick_save_gesture: str = "two_finger_hold_or_hud",
    quick_save_slot: int = 0,
    hover_before_click: bool = True,
    rpg_hud_tap_mode: str = "hover_then_activate",
    keep_original_aspect: bool = True,
    keep_original_quality: bool = True,
    extra_config: Optional[Dict[str, Any]] = None,
) -> str:
    """Generate a ready-to-use ``galaapk_config.tjs`` tailored for RPG/SLG HUD
    hover-before-click touch mapping and quick-save controls.

    Consumed automatically by ``galaapk/krkr2_compat.tjs`` (``Override.tjs``).
    """
    cfg: Dict[str, Any] = {
        "controlPreset": "rpg_slg",
        "rightClickGesture": right_click_gesture,
        "hoverBeforeClick": bool(hover_before_click),
        "rpgHudTapMode": rpg_hud_tap_mode,
        "quickSaveGesture": quick_save_gesture,
        "quickSaveSlot": int(quick_save_slot),
        "quickLoadGesture": "three_finger_tap_or_hud",
        "fontFace": font_face or "",
        "keepOriginalAspect": bool(keep_original_aspect),
        "keepOriginalQuality": bool(keep_original_quality),
        "enableTransitionFallback": True,
        "showErrorOverlay": True,
        "crashServerUrl": crash_server_url or "",
    }
    if extra_config:
        cfg.update(extra_config)

    lines = [
        "// Auto-generated by Galaapk hxv4_analyzer (RPG/SLG Touch & Quick-Save Profile)",
        "// Consumed by Override.tjs (krkr2_compat.tjs) at startup.",
        "global.galaapk_config = %[",
    ]
    items = list(cfg.items())
    for idx, (k, v) in enumerate(items):
        comma = "," if idx < len(items) - 1 else ""
        lines.append(f'    "{_tjs_escape(str(k))}" => {_tjs_literal(v)}{comma}')
    lines.append("];")
    lines.append("return global.galaapk_config;")
    return "\n".join(lines) + "\n"


def analyze_hxv4_game(
    game_dir: str,
    *,
    crash_server_url: str = "http://127.0.0.1:18765",
) -> LargeGameCompatibilityPlan:
    """Deeply analyze a KiriKiriZ / Hxv4 / RPG / >2 GiB game directory (read-only).

    Verified against Sickly Days (``f:\\gal\\病弱妹``).
    """
    root_dir = os.path.abspath(game_dir)
    info: GameInfo = detect_game(root_dir)

    # Scan for .sig files, version.dll, steam_api.dll, and all plugin DLLs
    sig_files: List[str] = []
    has_version_dll_hook = False
    has_steam_bridge = False
    all_plugins_map: Dict[str, str] = {p.lower(): p for p in info.detected_plugins}

    for dp, _dns, fns in os.walk(root_dir):
        rel = os.path.relpath(dp, root_dir)
        for fn in fns:
            low = fn.lower()
            rel_file = fn if rel == "." else os.path.join(rel, fn).replace("\\", "/")
            if low.endswith(".sig"):
                sig_files.append(rel_file)
            if rel == "." and low == "version.dll":
                has_version_dll_hook = True
            if low in ("steam_api.dll", "steam_api64.dll", "krkrsteam.dll"):
                has_steam_bridge = True
            if low.endswith(".dll") and (rel != "." or low in ("version.dll", "steam_api.dll")):
                all_plugins_map.setdefault(low, fn)

    sig_files.sort()

    hxv4_archives: List[str] = []
    encrypted_archives: List[str] = []
    plain_archives: List[str] = []
    for x in info.xp3_files:
        if x.protection == "hxv4":
            hxv4_archives.append(x.filename)
            encrypted_archives.append(x.filename)
        elif x.is_encrypted:
            encrypted_archives.append(x.filename)
        else:
            plain_archives.append(x.filename)

    win32_plugins = sorted(all_plugins_map.values(), key=str.lower)
    blocker_plugins: List[str] = []
    warning_plugins: List[str] = []
    for low_name, orig_name in sorted(all_plugins_map.items()):
        if low_name in CRITICAL_PLUGINS:
            _code, severity, _desc = CRITICAL_PLUGINS[low_name]
            if severity == "blocker":
                blocker_plugins.append(orig_name)
            elif severity == "warning":
                warning_plugins.append(orig_name)

    has_emote_psb = any(p.lower() in EMOTE_PSB_PLUGINS for p in win32_plugins)
    exceeds_limit = info.total_size > APK_SIZE_WARNING_BYTES
    cf_config = _parse_cf_files(root_dir)
    rpg_state = extract_rpg_save_metadata(root_dir)

    # Assemble structured blockers
    blockers: List[CompatibilityBlocker] = []

    if hxv4_archives:
        blockers.append(
            CompatibilityBlocker(
                code="E2001",
                category="hxv4",
                severity="blocker",
                title="KrkrZ Hxv4 Encrypted XP3 Archives",
                summary=(
                    f"{len(hxv4_archives)} XP3 archive(s) use KrkrZ Hxv4 encrypted indices and "
                    "obfuscated filenames; Android krkrsdl2/Kirikiroid2 cannot mount Hxv4 directly "
                    "without PC-side unpacking/decryption."
                ),
                affected_items=list(hxv4_archives),
            )
        )
    elif encrypted_archives:
        blockers.append(
            CompatibilityBlocker(
                code="E2002",
                category="hxv4",
                severity="blocker",
                title="Encrypted XP3 Archives",
                summary=(
                    f"{len(encrypted_archives)} XP3 archive(s) contain encrypted entries and "
                    "must be decrypted on PC before Android packaging."
                ),
                affected_items=list(encrypted_archives),
            )
        )

    if has_emote_psb:
        emote_found = [p for p in win32_plugins if p.lower() in EMOTE_PSB_PLUGINS]
        blockers.append(
            CompatibilityBlocker(
                code="E3001",
                category="emote_psb",
                severity="blocker",
                title="E-mote / PSB / PSD Closed-Source Win32 Plugins",
                summary=(
                    f"Detected {', '.join(emote_found)}. These are closed-source Win32 x86 native "
                    "plugins with no arm64 Android krkrsdl2 equivalent; Live2D/E-mote animations "
                    "require either static sprite fallback or a PC-side Windows emulation layer (Winlator/ExaGear)."
                ),
                affected_items=emote_found,
            )
        )

    if exceeds_limit:
        blockers.append(
            CompatibilityBlocker(
                code="E4001",
                category="size_limit",
                severity="blocker",
                title="Exceeds >2 GiB Single-APK / ZIP32 Limit",
                summary=(
                    f"True game data is {info.total_size / (1024 ** 3):.2f} GiB (>2.00 GiB safe single-APK limit). "
                    "Use Galaapk External-Data Bootstrap APK (~15-20 MB APK + ADB external XP3 push) "
                    "or Standard KRKR Package Export."
                ),
                affected_items=[f"{x.filename} ({x.size / (1024 ** 2):.1f} MB)" for x in info.xp3_files],
            )
        )

    if warning_plugins:
        blockers.append(
            CompatibilityBlocker(
                code="E3002",
                category="win32_plugin",
                severity="warning",
                title="Additional Win32 Audio/Script/Video Plugins",
                summary=(
                    f"Detected {', '.join(warning_plugins)}. Verify arm64 plugin equivalents "
                    "(e.g. libwuvorbis.so, pure-TJS2 KAGParser shim) and audio/video playback."
                ),
                affected_items=list(warning_plugins),
            )
        )

    if sig_files or has_version_dll_hook:
        sig_items = list(sig_files[:10])
        if len(sig_files) > 10:
            sig_items.append(f"... (+{len(sig_files) - 10} more .sig files)")
        if has_version_dll_hook:
            sig_items.insert(0, "version.dll (KirikiriTools / Hxv4 hook)")
        blockers.append(
            CompatibilityBlocker(
                code="E2004",
                category="signature",
                severity="info",
                title="RSA .sig Signatures & Win32 Hook DLL Detected",
                summary=(
                    f"Found {len(sig_files)} .sig file(s)"
                    + (" and version.dll hook" if has_version_dll_hook else "")
                    + ". Strip .sig and Win32 .dll/.exe files when staging the clean Android data folder."
                ),
                affected_items=sig_items,
            )
        )

    # Build step-by-step PC preprocessing instructions
    steps: List[PreprocessingStep] = []
    step_no = 1

    if info.backup_archives:
        steps.append(
            PreprocessingStep(
                step=step_no,
                title="Exclude Backup Archives from Staging",
                action=(
                    f"Do NOT copy the {len(info.backup_archives)} backup archive(s) "
                    f"({info.backup_archives_size / (1024 ** 3):.2f} GiB: {', '.join(info.backup_archives[:2])}) "
                    "to Android. Galaapk automatically excludes .rar/.zip/.7z backups."
                ),
                tools=["Galaapk"],
            )
        )
        step_no += 1

    if hxv4_archives or encrypted_archives:
        steps.append(
            PreprocessingStep(
                step=step_no,
                title="Unpack & Decrypt Hxv4 XP3 Archives on PC",
                action=(
                    "Run KirikiriTools (Cxdec/Hxv4 dumper via version.dll) or GARbro with the game's "
                    "KrkrZ key on Windows to extract all Hxv4 XP3s "
                    f"({', '.join(hxv4_archives or encrypted_archives)}) into a clean unencrypted folder, "
                    "then repack into standard unencrypted XP3 v1/v2 archives (data.xp3, voice.xp3, etc.)."
                ),
                tools=["KirikiriTools", "GARbro", "xp3packer"],
                notes="Verify every output .xp3 reports protection='plain' in Galaapk before Android deployment.",
            )
        )
        step_no += 1

    if sig_files or has_version_dll_hook or win32_plugins:
        steps.append(
            PreprocessingStep(
                step=step_no,
                title="Strip Win32 Binaries & RSA .sig Files",
                action=(
                    "Exclude Windows-only binaries (*.exe, *.dll, version.dll, steam_api.dll, plugin/*.dll) "
                    f"and {len(sig_files)} .sig signature file(s) from the clean Android data directory."
                ),
                tools=["Galaapk External-Data Deployer"],
            )
        )
        step_no += 1

    if has_emote_psb:
        steps.append(
            PreprocessingStep(
                step=step_no,
                title="Handle E-mote / PSB Animations",
                action=(
                    "Because emoteplayer.dll / psbfile.dll / psd.dll are closed-source Win32 x86 DLLs "
                    "with no arm64 krkrsdl2 port, either provide static PNG/TLG sprite fallbacks in "
                    "patch.xp3 or run the Windows build under Winlator/Mobox if full E-mote motion is required."
                ),
                tools=["FreeMote / PSBDecompile", "krkrsdl2 (static fallback)", "Winlator (full Win32)"],
            )
        )
        step_no += 1

    if exceeds_limit:
        steps.append(
            PreprocessingStep(
                step=step_no,
                title="Build External-Data Bootstrap APK & Push XP3s via ADB",
                action=(
                    "Use Galaapk External-Data Builder to generate a lightweight ~15-20 MB Bootstrap APK "
                    "containing Override.tjs, galaapk_config.tjs (rpg_slg preset), and a CJK font, then push "
                    "the clean unencrypted XP3s to /sdcard/Android/data/<package>/files/ via "
                    "deploy_external_data_via_adb()."
                ),
                tools=["Galaapk external_data_builder", "adb"],
                notes="Alternatively, export a Standard KRKR Package for Tyranor/Kirikiroid2.",
            )
        )
    else:
        steps.append(
            PreprocessingStep(
                step=step_no,
                title="Package Clean Folder into Standalone APK",
                action=(
                    "Feed the clean unencrypted folder into Galaapk build_kirikiri_apk() with "
                    "the generated rpg_slg galaapk_config.tjs."
                ),
                tools=["Galaapk builder"],
            )
        )

    # Determine recommended strategy
    if hxv4_archives and exceeds_limit:
        recommended_strategy = "pc_decrypt_then_external_data_apk"
    elif exceeds_limit:
        recommended_strategy = "external_data_apk"
    elif hxv4_archives or encrypted_archives:
        recommended_strategy = "pc_decrypt_then_apk"
    elif has_emote_psb:
        recommended_strategy = "krkr_or_winlator_with_fallback"
    else:
        recommended_strategy = "standard_apk"

    preferred_font = rpg_state.preferred_fonts[0] if rpg_state.preferred_fonts else ""
    config_tjs = generate_rpg_slg_config_tjs(
        font_face=preferred_font,
        crash_server_url=crash_server_url,
    )

    return LargeGameCompatibilityPlan(
        game_name=info.name,
        root_dir=root_dir,
        engine=info.engine,
        total_game_bytes=info.total_size,
        backup_archive_bytes=info.backup_archives_size,
        backup_archives=list(info.backup_archives),
        exceeds_single_apk_limit=exceeds_limit,
        hxv4_archives=hxv4_archives,
        encrypted_archives=encrypted_archives,
        plain_archives=plain_archives,
        sig_files=sig_files,
        has_version_dll_hook=has_version_dll_hook,
        has_steam_bridge=has_steam_bridge,
        cf_config=cf_config,
        win32_plugins=win32_plugins,
        blocker_plugins=blocker_plugins,
        warning_plugins=warning_plugins,
        has_emote_psb=has_emote_psb,
        rpg_state=rpg_state,
        blockers=blockers,
        pc_preprocessing_steps=steps,
        recommended_strategy=recommended_strategy,
        config_tjs=config_tjs,
    )
