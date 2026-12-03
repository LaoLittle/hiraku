"""Lossless KiriKiri2/Z mobile package exporter for Tyranor / Kirikiroid2."""
from __future__ import annotations

import dataclasses
import hashlib
import json
import os
import shutil
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, List, Optional, Tuple

from .detector import GameInfo, detect_game, is_backup_archive
from .encoding_tools import EncodingScanReport, scan_directory_encodings
from .errors import PorterError


COMPAT_SHIM_PATH = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "krkr2_compat.tjs"
)

# Windows-only executables/binaries that Android runtimes cannot execute directly
WIN_BINARY_EXTENSIONS = frozenset({".exe", ".dll", ".tpm", ".lnk", ".url", ".bat", ".cmd", ".msi"})

# Backup/distribution archives frequently left inside PC game folders that must be excluded
BACKUP_ARCHIVE_EXTENSIONS = frozenset({".rar", ".zip", ".7z", ".tar", ".gz", ".xz", ".iso"})

SINGLE_APK_SAFE_LIMIT_BYTES = 2 * 1024 * 1024 * 1024  # 2 GiB

# Known KiriKiri Windows plugins and their mobile compatibility notes
KNOWN_PLUGIN_NOTES: Dict[str, str] = {
    "wuvorbis.dll": "OGG Vorbis audio decoder — built into Kirikiroid2 & Tyranor; official krkrsdl2 needs wuvorbis.",
    "wuopus.dll": "Opus audio decoder — check Tyranor/FFmpeg audio playback on mobile.",
    "wutcwf.dll": "TCWF audio decoder — rarely needed on mobile; check voice playback.",
    "wumsadp.dll": "MS-ADPCM WAV decoder — usually supported by FFmpeg/SDL2.",
    "krmovie.dll": "DirectShow video playback — WMV/MPEG movies may require Kirikiroid2/Tyranor FFmpeg backend.",
    "alphamovie.dll": "AlphaMovie transparent video plugin — Win32-only; may not render on Android.",
    "extrans.dll": "Extended transitions (wave/mosaic/turn/etc.) — Override.tjs shim falls back gracefully to crossfade.",
    "fstat.dll": "Filesystem stat plugin — partially shimmed in Kirikiroid2/Tyranor/krkrsdl2.",
    "krflash.dll": "Adobe Flash plugin — unsupported on Android; games using Flash mini-games may skip them.",
    "kagparser.dll": "KAG scenario parser — built into Kirikiroid2/Tyranor and provided via pure-TJS2 shim in Override.tjs.",
    "kagparserex.dll": "Extended KAGParserEx (KAGEX/WorldExtension) — verify scenario compatibility on Tyranor.",
    "emoteplayer.dll": "E-mote Live2D-like Win32 plugin — closed-source x86 DLL, NOT supported natively on Android.",
    "psbfile.dll": "E-mote PSB archive plugin — closed-source Win32 DLL, requires PC-side unpacking if used for scripts/sprites.",
    "psd.dll": "PSD layered character plugin — Win32-only unless supported by Tyranor/Kirikiroid2 build.",
    "packinone.dll": "PackinOne KiriKiriZ plugin — verify resource loading on mobile.",
    "krkrsteam.dll": "Steamworks bridge DLL — harmless to omit on Android if game does not hard-require Steam DRM.",
    "version.dll": "Windows DLL hook (often KirikiriTools / Hxv4 loader) — indicates PC-side decryption may be required.",
    "layerexdraw.dll": "Extended GDI+/AGG drawing plugin — check UI/text rendering on mobile.",
    "layereximage.dll": "Extended image effects plugin — check filters on mobile.",
    "varfile.dll": "In-memory storage plugin — check save/load behavior.",
    "xp3filter.tjs": "Custom XP3 decryption filter — required if archives are encrypted.",
}


@dataclass
class KrkrExportOptions:
    """User-configurable options for lossless KRKR mobile package export."""

    game_dir: str
    output_dir: str
    use_hardlinks: bool = False
    exclude_win_binaries: bool = True
    exclude_backup_archives: bool = True
    inject_compat_shim: bool = True
    font_path: Optional[str] = None
    font_face: Optional[str] = None
    right_click_gesture: str = "two_finger_or_back"
    control_preset: str = "standard"
    keep_original_aspect: bool = True
    keep_original_quality: bool = True
    crash_server_url: str = ""
    scan_encodings: bool = True
    verify_export: bool = True
    verify_full_hash: bool = False
    extra_config: Dict[str, Any] = field(default_factory=dict)


@dataclass
class KrkrExportResult:
    """Summary of an exported Tyranor/Kirikiroid2-ready KRKR package."""

    output_dir: str
    game_info: GameInfo
    effective_size_bytes: int = 0
    copied_files: List[str] = field(default_factory=list)
    hardlinked_files: List[str] = field(default_factory=list)
    excluded_backups: List[str] = field(default_factory=list)
    injected_files: List[str] = field(default_factory=list)
    bundled_fonts: List[str] = field(default_factory=list)
    detected_plugins: List[str] = field(default_factory=list)
    encoding_report: Optional[EncodingScanReport] = None
    readme_path: str = ""
    verified: bool = False
    verified_files: int = 0
    verification_errors: List[str] = field(default_factory=list)
    warnings: List[str] = field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "output_dir": self.output_dir,
            "game_info": dataclasses.asdict(self.game_info),
            "effective_size_bytes": self.effective_size_bytes,
            "copied_count": len(self.copied_files),
            "hardlinked_count": len(self.hardlinked_files),
            "excluded_backups": list(self.excluded_backups),
            "injected_files": list(self.injected_files),
            "bundled_fonts": list(self.bundled_fonts),
            "detected_plugins": list(self.detected_plugins),
            "encoding_report": (
                self.encoding_report.to_dict() if self.encoding_report else None
            ),
            "readme_path": self.readme_path,
            "verified": self.verified,
            "verified_files": self.verified_files,
            "verification_errors": list(self.verification_errors),
            "warnings": list(self.warnings),
        }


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


def generate_galaapk_config_tjs(options: KrkrExportOptions) -> str:
    """Generate valid TJS2 configuration script consumed by krkr2_compat.tjs."""
    cfg: Dict[str, Any] = {
        "rightClickGesture": options.right_click_gesture,
        "controlPreset": options.control_preset,
        "fontFace": options.font_face or "",
        "bundledFont": os.path.basename(options.font_path) if options.font_path else "",
        "keepOriginalAspect": bool(options.keep_original_aspect),
        "keepOriginalQuality": bool(options.keep_original_quality),
        "crashServerUrl": options.crash_server_url or "",
    }
    for k, v in options.extra_config.items():
        cfg[str(k)] = v

    lines = [
        "// Auto-generated by Galaapk krkr_exporter",
        "global.GALAAPK_CONFIG = %[",
    ]
    items = list(cfg.items())
    for idx, (k, v) in enumerate(items):
        comma = "," if idx < len(items) - 1 else ""
        lines.append(f'    "{_tjs_escape(k)}" => {_tjs_literal(v)}{comma}')
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def _write_utf16le_bom(path: str, text: str) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "wb") as f:
        f.write(b"\xff\xfe" + text.encode("utf-16-le"))


_FULL_HASH_THRESHOLD = 16 * 1024 * 1024  # 16 MiB
_SAMPLE_WINDOW = 1 * 1024 * 1024          # 1 MiB head/mid/tail sample


def _file_fingerprint(path: str, full_hash: bool = False) -> Tuple[int, str]:
    """Return (size_bytes, sha256_hex) using full hash for <=16 MiB or sampled head/mid/tail for huge files."""
    size = os.path.getsize(path)
    h = hashlib.sha256()
    h.update(f"size:{size}:".encode("ascii"))
    with open(path, "rb") as f:
        if full_hash or size <= _FULL_HASH_THRESHOLD:
            while True:
                chunk = f.read(1024 * 1024)
                if not chunk:
                    break
                h.update(chunk)
        else:
            # Head
            h.update(f.read(_SAMPLE_WINDOW))
            # Middle
            mid_off = max(0, (size // 2) - (_SAMPLE_WINDOW // 2))
            f.seek(mid_off)
            h.update(f.read(_SAMPLE_WINDOW))
            # Tail
            f.seek(max(0, size - _SAMPLE_WINDOW))
            h.update(f.read(_SAMPLE_WINDOW))
    return size, h.hexdigest()


def verify_krkr_export(
    src_dir: str,
    dst_dir: str,
    exported_pairs: List[Tuple[str, str]],
    full_hash: bool = False,
) -> Tuple[bool, int, List[str]]:
    """Verify exported files losslessly match source files (size + SHA-256 fingerprint).

    Args:
        src_dir: Original game directory.
        dst_dir: Exported KRKR package directory.
        exported_pairs: List of (src_rel_path, dst_rel_path) pairs.
        full_hash: If True, compute full-file SHA-256 regardless of file size.

    Returns:
        (all_ok, verified_count, error_messages)
    """
    verified_count = 0
    errors: List[str] = []

    for src_rel, dst_rel in exported_pairs:
        src_fp = os.path.join(src_dir, src_rel)
        dst_fp = os.path.join(dst_dir, dst_rel)
        if not os.path.isfile(dst_fp):
            errors.append(f"Missing exported file: {dst_rel}")
            continue
        if not os.path.isfile(src_fp):
            errors.append(f"Missing source file during verification: {src_rel}")
            continue
        try:
            src_sz, src_digest = _file_fingerprint(src_fp, full_hash=full_hash)
            dst_sz, dst_digest = _file_fingerprint(dst_fp, full_hash=full_hash)
        except OSError as exc:
            errors.append(f"Verification I/O error for {dst_rel}: {exc}")
            continue

        if src_sz != dst_sz:
            errors.append(
                f"Size mismatch for {dst_rel}: src={src_sz} bytes != dst={dst_sz} bytes"
            )
            continue
        if src_digest != dst_digest:
            errors.append(f"Checksum mismatch for {dst_rel}: src={src_digest[:12]} != dst={dst_digest[:12]}")
            continue
        verified_count += 1

    return (len(errors) == 0), verified_count, errors


def _transfer_lossless(src: str, dst: str, use_hardlinks: bool) -> str:
    """Copy or hardlink src -> dst losslessly without modifying src.

    Returns "hardlink" or "copy".
    """
    os.makedirs(os.path.dirname(os.path.abspath(dst)), exist_ok=True)
    if os.path.exists(dst):
        os.remove(dst)
    if use_hardlinks:
        try:
            os.link(src, dst)
            return "hardlink"
        except OSError:
            pass
    shutil.copy2(src, dst)
    return "copy"


def _build_readme_mobile(
    info: GameInfo,
    options: KrkrExportOptions,
    detected_plugins: List[str],
    encoding_report: Optional[EncodingScanReport],
    bundled_fonts: List[str],
    warnings: List[str],
) -> str:
    lines: List[str] = [
        f"=== Galaapk Mobile KRKR Package: {info.name} ===",
        "",
        "This folder was exported LOSSLESSLY from the original PC game directory.",
        "No original XP3 archives, images, audio, or videos were re-encoded or modified.",
        "",
        "[Game Summary]",
        f"  Game Name   : {info.name}",
        f"  Engine      : {info.engine}",
        f"  Total Size  : {info.total_size / (1024 * 1024):.2f} MB",
        f"  Control Mode: {options.control_preset} (right-click: {options.right_click_gesture})",
        f"  Quality     : Original lossless (keepOriginalQuality={options.keep_original_quality})",
        "",
    ]

    if info.xp3_files:
        lines.append("[XP3 Archives]")
        for x in info.xp3_files:
            enc_note = (
                f"ENCRYPTED ({x.encrypted_files}/{x.total_files})"
                if x.is_encrypted
                else f"unencrypted ({x.total_files} files)"
            )
            if x.error:
                enc_note = f"ERROR: {x.error}"
            lines.append(
                f"  - {x.filename}: {x.size / (1024 * 1024):.2f} MB, {enc_note}"
            )
        lines.append("")

    if encoding_report is not None:
        lines.append("[Detected Script Encodings]")
        lines.append(f"  Primary Encoding : {encoding_report.primary_encoding}")
        lines.append(f"  Scripts Scanned  : {encoding_report.files_scanned}")
        for enc, cnt in sorted(
            encoding_report.encoding_counts.items(), key=lambda kv: -kv[1]
        ):
            lines.append(f"  - {enc}: {cnt}")
        if encoding_report.mismatches:
            lines.append("  Encoding Notes:")
            for m in encoding_report.mismatches:
                lines.append(f"    * {m}")
        lines.append("")

    if detected_plugins:
        lines.append("[Detected Windows Plugins (.dll / .tpm)]")
        for plugin in detected_plugins:
            note = KNOWN_PLUGIN_NOTES.get(
                plugin.lower(),
                "Native Windows plugin — may not be supported on Android unless built into Tyranor/Kirikiroid2.",
            )
            lines.append(f"  - {plugin}: {note}")
        lines.append("")

    if bundled_fonts:
        lines.append("[Bundled Fonts]")
        for fnt in bundled_fonts:
            lines.append(f"  - {fnt}")
        lines.append("")

    if warnings:
        lines.append("[Compatibility Warnings]")
        for w in warnings:
            lines.append(f"  ! {w}")
        lines.append("")

    lines.extend(
        [
            "[How to Play on Android (Tyranor / Kirikiroid2)]",
            "  1. Copy this entire folder to your phone (e.g. /sdcard/Games/" + info.name + ").",
            "  2. Open Tyranor (recommended for 64-bit Android 14/15/16) or Kirikiroid2.",
            "  3. Add the game and select 'data.xp3' (or startup.tjs) inside this folder.",
            "  4. Override.tjs and galaapk_config.tjs will load automatically for mobile compatibility.",
            "",
        ]
    )
    return "\n".join(lines)


def export_krkr_package(
    options: KrkrExportOptions,
    progress_cb: Optional[Callable[[str, float], None]] = None,
) -> KrkrExportResult:
    """Export a KiriKiri2/Z game directory into a clean, lossless Tyranor/Kirikiroid2 package."""
    src_root = os.path.abspath(options.game_dir)
    dst_root = os.path.abspath(options.output_dir)

    if not os.path.isdir(src_root):
        raise PorterError(
            code="E1001",
            reason=f"Source game directory not found: {src_root}",
        )
    if src_root == dst_root or dst_root.startswith(src_root + os.sep):
        raise PorterError(
            code="E3004",
            reason="Output directory cannot be the same as or inside the source game directory.",
            details={"game_dir": src_root, "output_dir": dst_root},
        )

    info = detect_game(src_root)
    if info.engine != "KiriKiri":
        raise PorterError(
            code="E1002",
            reason=f"KRKR exporter requires a KiriKiri2/Z game, but detected '{info.engine}'.",
            details={"engine": info.engine, "game_dir": src_root},
        )

    if options.font_path and not os.path.isfile(options.font_path):
        raise PorterError(
            code="E3003",
            reason=f"Specified custom font file not found: {options.font_path}",
        )

    os.makedirs(dst_root, exist_ok=True)
    result = KrkrExportResult(
        output_dir=dst_root,
        game_info=info,
        warnings=list(info.warnings),
    )

    if progress_cb:
        progress_cb("Scanning game files...", 0.05)

    # Gather all files in src_root without modifying anything in src_root
    all_files: List[tuple[str, str]] = []
    detected_plugins_set: set[str] = set()
    effective_size = 0
    for dp, _dns, fns in os.walk(src_root):
        for fn in sorted(fns):
            fp = os.path.join(dp, fn)
            rel = os.path.relpath(fp, src_root)
            rel_norm = rel.replace("\\", "/")
            ext = os.path.splitext(fn)[1].lower()
            if ext in (".dll", ".tpm") or fn.lower() == "xp3filter.tjs":
                detected_plugins_set.add(fn)
            if options.exclude_backup_archives and (ext in BACKUP_ARCHIVE_EXTENSIONS or is_backup_archive(fn)):
                result.excluded_backups.append(rel_norm)
                continue
            if options.exclude_win_binaries and ext in WIN_BINARY_EXTENSIONS:
                continue
            try:
                effective_size += os.path.getsize(fp)
            except OSError:
                pass
            all_files.append((fp, rel))

    result.effective_size_bytes = effective_size
    result.detected_plugins = sorted(detected_plugins_set)
    if result.excluded_backups:
        result.warnings.append(
            f"Excluded {len(result.excluded_backups)} backup archive(s) "
            f"({', '.join(result.excluded_backups[:5])}) from export."
        )
    if effective_size > SINGLE_APK_SAFE_LIMIT_BYTES:
        result.warnings.append(
            f"Effective game size ({effective_size / (1024**3):.2f} GiB) exceeds 2 GiB single-APK limit; "
            "KRKR Package Export (external folder for Tyranor/Kirikiroid2) is recommended."
        )
    blocker_dlls = [
        p for p in result.detected_plugins
        if p.lower() in ("emoteplayer.dll", "psbfile.dll", "psd.dll", "alphamovie.dll")
    ]
    if blocker_dlls:
        result.warnings.append(
            f"Detected Win32-only closed-source plugin(s): {', '.join(blocker_dlls)} "
            "(E2004: may not work on Android without PC-side unpacking)."
        )

    # Copy / hardlink all game files losslessly
    total = max(1, len(all_files))
    exported_pairs: List[Tuple[str, str]] = []
    for idx, (src_fp, rel) in enumerate(all_files):
        dst_rel = rel
        dst_fp = os.path.join(dst_root, rel)
        # Preserve any existing top-level Override.tjs by saving it as Override_orig.tjs
        if (
            options.inject_compat_shim
            and rel.replace("\\", "/").lower() == "override.tjs"
        ):
            dst_rel = "Override_orig.tjs"
            dst_fp = os.path.join(dst_root, dst_rel)
            result.warnings.append(
                "Original Override.tjs was preserved as Override_orig.tjs in output folder."
            )

        try:
            mode = _transfer_lossless(src_fp, dst_fp, use_hardlinks=options.use_hardlinks)
        except OSError as exc:
            raise PorterError(
                code="E3004",
                reason=f"Failed to export '{rel}': {exc}",
                details={"src": src_fp, "dst": dst_fp},
            ) from exc

        rel_norm = rel.replace("\\", "/")
        exported_pairs.append((rel, dst_rel))
        if mode == "hardlink":
            result.hardlinked_files.append(rel_norm)
        else:
            result.copied_files.append(rel_norm)

        if progress_cb:
            progress_cb(f"Exporting {rel_norm}", 0.1 + 0.65 * ((idx + 1) / total))

    # Optional custom font bundling
    if options.font_path:
        font_name = os.path.basename(options.font_path)
        fonts_dir = os.path.join(dst_root, "fonts")
        dst_font = os.path.join(fonts_dir, font_name)
        _transfer_lossless(options.font_path, dst_font, use_hardlinks=False)
        result.bundled_fonts.append(f"fonts/{font_name}")
        result.injected_files.append(f"fonts/{font_name}")

    for existing_font in info.fonts:
        rel_font = os.path.relpath(existing_font, src_root).replace("\\", "/")
        if rel_font not in result.bundled_fonts:
            result.bundled_fonts.append(rel_font)

    # Inject Override.tjs compatibility shim (UTF-16LE with BOM)
    if options.inject_compat_shim:
        if os.path.isfile(COMPAT_SHIM_PATH):
            with open(COMPAT_SHIM_PATH, "r", encoding="utf-8") as sf:
                compat_text = sf.read()
            _write_utf16le_bom(os.path.join(dst_root, "Override.tjs"), compat_text)
            result.injected_files.append("Override.tjs")
        else:
            result.warnings.append(
                f"Compat shim not found at {COMPAT_SHIM_PATH}; skipped Override.tjs injection."
            )

    # Inject galaapk_config.tjs (UTF-16LE with BOM)
    config_text = generate_galaapk_config_tjs(options)
    _write_utf16le_bom(os.path.join(dst_root, "galaapk_config.tjs"), config_text)
    result.injected_files.append("galaapk_config.tjs")

    # Optional encoding scan (read-only on source)
    if options.scan_encodings:
        if progress_cb:
            progress_cb("Scanning script encodings...", 0.85)
        result.encoding_report = scan_directory_encodings(src_root, include_xp3=True)
        for mismatch in result.encoding_report.mismatches:
            if mismatch not in result.warnings:
                result.warnings.append(mismatch)

    # Post-export lossless integrity verification pass (modeled on hiraku hdp-verify)
    if options.verify_export:
        if progress_cb:
            progress_cb("Verifying lossless export integrity...", 0.90)
        ok, v_count, v_errors = verify_krkr_export(
            src_root, dst_root, exported_pairs, full_hash=options.verify_full_hash
        )
        result.verified = ok
        result.verified_files = v_count
        result.verification_errors = v_errors
        for ve in v_errors:
            result.warnings.append(f"Verification failed: {ve}")

    # Write README_MOBILE.txt
    readme_text = _build_readme_mobile(
        info=info,
        options=options,
        detected_plugins=result.detected_plugins,
        encoding_report=result.encoding_report,
        bundled_fonts=result.bundled_fonts,
        warnings=result.warnings,
    )
    readme_path = os.path.join(dst_root, "README_MOBILE.txt")
    with open(readme_path, "w", encoding="utf-8") as rf:
        rf.write(readme_text)
    result.readme_path = readme_path
    result.injected_files.append("README_MOBILE.txt")

    if progress_cb:
        progress_cb("KRKR package export complete.", 1.0)

    return result
