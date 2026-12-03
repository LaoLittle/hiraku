"""NScripter / ONScripter analyzer, decoder, and lossless Android package exporter.

Supports:
- Decoding ``^0x84`` obfuscated ``nscript.dat`` scripts with automatic
  GBK/CP936 vs Shift-JIS/CP932 encoding detection.
- Parsing ``.nsa`` archive headers (entry count, offsets, SPB/LZSS/none
  compression types, filenames, sizes) read-only without modifying sources.
- Exporting a clean, lossless ONScripter / Tyranor-ready Android package
  (excluding backup archives and Win32 binaries, bundling ``default.ttf``,
  generating ``ons.cfg`` and ``README_ONS.txt`` with verified checksums).
"""
from __future__ import annotations

import hashlib
import os
import re
import shutil
import struct
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, List, Optional, Tuple

from .detector import is_backup_archive


NSCRIPT_XOR_KEY = 0x84

BACKUP_ARCHIVE_EXTENSIONS = frozenset(
    {".7z", ".rar", ".zip", ".tar", ".gz", ".xz", ".iso", ".mds"}
)
WIN_BINARY_EXTENSIONS = frozenset(
    {".exe", ".dll", ".bat", ".cmd", ".msi", ".lnk", ".url", ".scr"}
)

NSA_COMPRESSION_NAMES: Dict[int, str] = {
    0: "none",
    1: "SPB",
    2: "LZSS",
    4: "NBZ",
}

_MODE_RESOLUTIONS: Dict[str, Tuple[int, int]] = {
    "320": (320, 240),
    "400": (400, 300),
    "640": (640, 480),
    "800": (800, 600),
    "1024": (1024, 768),
    "1280": (1280, 720),
    "1920": (1920, 1080),
}

_DEFAULT_CJK_FONT_CANDIDATES: Tuple[str, ...] = (
    r"C:\Windows\Fonts\simhei.ttf",
    r"C:\Windows\Fonts\simkai.ttf",
    r"C:\Windows\Fonts\simfang.ttf",
    r"C:\Windows\Fonts\yumin.ttf",
    r"C:\Windows\Fonts\NotoSansSC-VF.ttf",
    r"C:\Windows\Fonts\NotoSansJP-VF.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
)

_FULL_HASH_THRESHOLD = 16 * 1024 * 1024  # 16 MiB
_SAMPLE_WINDOW = 1024 * 1024  # 1 MiB


# ---------------------------------------------------------------------------
# nscript.dat Decoder
# ---------------------------------------------------------------------------

@dataclass
class NscriptDecodeResult:
    """Decoded NScripter script and extracted metadata."""

    path: str
    raw_size: int
    encoding: str
    replacement_count: int
    text: str
    caption: Optional[str] = None
    versionstr: Optional[str] = None
    resolution: Optional[Tuple[int, int]] = None
    uses_nsa: bool = False

    def to_dict(self) -> Dict[str, Any]:
        return {
            "path": self.path,
            "raw_size": self.raw_size,
            "encoding": self.encoding,
            "replacement_count": self.replacement_count,
            "text_length": len(self.text),
            "caption": self.caption,
            "versionstr": self.versionstr,
            "resolution": list(self.resolution) if self.resolution else None,
            "uses_nsa": self.uses_nsa,
        }


def _score_decoded_text(text: str, enc: str) -> float:
    """Heuristic quality score for distinguishing GBK/CP936 vs Shift-JIS/CP932."""
    repl = text.count("\ufffd")
    score = -repl * 50.0

    hiragana = 0
    katakana = 0
    halfwidth_kana = 0
    cjk = 0
    fullwidth_punct = 0

    for ch in text:
        code = ord(ch)
        if 0x3040 <= code <= 0x309F:
            hiragana += 1
        elif 0x30A0 <= code <= 0x30FF:
            katakana += 1
        elif 0xFF61 <= code <= 0xFF9F:
            halfwidth_kana += 1
        elif 0x4E00 <= code <= 0x9FFF:
            cjk += 1
        elif (0x3000 <= code <= 0x303F) or (0xFF01 <= code <= 0xFF60):
            fullwidth_punct += 1

    # Half-width katakana in NScripter scripts is almost always GBK misdecoded as CP932
    score -= halfwidth_kana * 8.0
    score += cjk * 1.5
    score += fullwidth_punct * 2.0

    if enc.lower() in ("cp932", "shift_jis", "sjis"):
        score += (hiragana + katakana) * 4.0
    else:
        # GBK rarely has isolated kana unless Japanese title/terms appear
        score += (hiragana + katakana) * 0.5

    return score


def _detect_nscript_encoding(raw_plain: bytes, preferred: str = "gbk") -> str:
    """Auto-detect between GBK/CP936 and Shift-JIS/CP932 on XOR-decoded bytes."""
    sample = raw_plain[: min(len(raw_plain), 65536)]
    gbk_text = sample.decode("gbk", errors="replace")
    sjis_text = sample.decode("cp932", errors="replace")

    gbk_score = _score_decoded_text(gbk_text, "gbk")
    sjis_score = _score_decoded_text(sjis_text, "cp932")

    if gbk_score > sjis_score:
        return "gbk"
    if sjis_score > gbk_score:
        return "cp932"
    return preferred


def _parse_nscript_header_meta(
    text: str,
) -> Tuple[Optional[str], Optional[str], Optional[Tuple[int, int]], bool]:
    """Extract caption, versionstr, resolution, and nsa flag from script header."""
    head = text[:8192]
    caption: Optional[str] = None
    versionstr: Optional[str] = None
    resolution: Optional[Tuple[int, int]] = None
    uses_nsa = False

    m_mode = re.search(r";mode(\d+)", head, flags=re.IGNORECASE)
    if m_mode:
        resolution = _MODE_RESOLUTIONS.get(m_mode.group(1))
    else:
        m_custom = re.search(r";mode\s*(\d+)\s*[,xX]\s*(\d+)", head, flags=re.IGNORECASE)
        if m_custom:
            resolution = (int(m_custom.group(1)), int(m_custom.group(2)))

    m_cap = re.search(r'^\s*caption\s+"([^"]*)"', head, flags=re.IGNORECASE | re.MULTILINE)
    if m_cap:
        caption = m_cap.group(1).strip()

    m_ver = re.search(r'^\s*versionstr\s+(.+)$', head, flags=re.IGNORECASE | re.MULTILINE)
    if m_ver:
        versionstr = m_ver.group(1).strip()

    if re.search(r"^\s*nsa\s*$", head, flags=re.IGNORECASE | re.MULTILINE):
        uses_nsa = True

    return caption, versionstr, resolution, uses_nsa


def decode_nscript_dat(
    path: str,
    encoding: str = "gbk",
    *,
    auto_detect: bool = True,
) -> NscriptDecodeResult:
    """Decode a ``^0x84`` obfuscated ``nscript.dat`` file without modifying it.

    When ``auto_detect=True`` (default), automatically selects between
    ``gbk`` (CP936) and ``cp932`` (Shift-JIS), using ``encoding`` as the
    tie-breaker for ASCII-only scripts. Set ``auto_detect=False`` to force
    ``encoding`` verbatim.
    """
    abs_path = os.path.abspath(path)
    if not os.path.isfile(abs_path):
        raise FileNotFoundError(f"nscript.dat not found: {abs_path}")

    with open(abs_path, "rb") as f:
        raw = f.read()

    # Fast single-byte XOR via bytes.translate
    xor_table = bytes(i ^ NSCRIPT_XOR_KEY for i in range(256))
    plain_bytes = raw.translate(xor_table)

    chosen_enc = (
        _detect_nscript_encoding(plain_bytes, preferred=encoding)
        if auto_detect
        else encoding
    )
    text = plain_bytes.decode(chosen_enc, errors="replace")
    repl_count = text.count("\ufffd")
    caption, versionstr, resolution, uses_nsa = _parse_nscript_header_meta(text)

    return NscriptDecodeResult(
        path=abs_path,
        raw_size=len(raw),
        encoding=chosen_enc,
        replacement_count=repl_count,
        text=text,
        caption=caption,
        versionstr=versionstr,
        resolution=resolution,
        uses_nsa=uses_nsa,
    )


# ---------------------------------------------------------------------------
# .nsa Archive Inspector
# ---------------------------------------------------------------------------

@dataclass
class NsaEntry:
    """Single file record inside an NScripter ``.nsa`` archive."""

    filename: str
    compression_id: int
    compression_type: str
    relative_offset: int
    absolute_offset: int
    compressed_size: int
    original_size: int

    def to_dict(self) -> Dict[str, Any]:
        return {
            "filename": self.filename,
            "compression_id": self.compression_id,
            "compression_type": self.compression_type,
            "relative_offset": self.relative_offset,
            "absolute_offset": self.absolute_offset,
            "compressed_size": self.compressed_size,
            "original_size": self.original_size,
        }


@dataclass
class NsaArchiveInfo:
    """Parsed metadata for an NScripter ``.nsa`` archive."""

    path: str
    file_size: int
    entry_count: int
    base_offset: int
    header_valid: bool
    compression_counts: Dict[str, int] = field(default_factory=dict)
    total_compressed_size: int = 0
    total_original_size: int = 0
    entries: List[NsaEntry] = field(default_factory=list)

    def to_dict(self, *, include_entries: bool = False) -> Dict[str, Any]:
        data: Dict[str, Any] = {
            "path": self.path,
            "file_size": self.file_size,
            "entry_count": self.entry_count,
            "base_offset": self.base_offset,
            "header_valid": self.header_valid,
            "compression_counts": dict(self.compression_counts),
            "total_compressed_size": self.total_compressed_size,
            "total_original_size": self.total_original_size,
        }
        if include_entries:
            data["entries"] = [e.to_dict() for e in self.entries]
        return data


def _decode_nsa_filename(raw_name: bytes) -> str:
    for enc in ("cp932", "gbk", "utf-8"):
        try:
            return raw_name.decode(enc)
        except UnicodeDecodeError:
            continue
    return raw_name.decode("cp932", errors="replace")


def inspect_nsa_archive(path: str) -> NsaArchiveInfo:
    """Parse an NScripter ``.nsa`` archive header read-only.

    NSA binary header layout (big-endian):
      - ``uint16`` entry_count
      - ``uint32`` base_offset (start of data section)
      - Repeated ``entry_count`` times:
          - NUL-terminated filename
          - ``uint8``  compression_type (0=none, 1=SPB, 2=LZSS, 4=NBZ)
          - ``uint32`` relative_offset (from ``base_offset``)
          - ``uint32`` compressed_size
          - ``uint32`` original_size
    """
    abs_path = os.path.abspath(path)
    if not os.path.isfile(abs_path):
        raise FileNotFoundError(f"NSA archive not found: {abs_path}")

    file_size = os.path.getsize(abs_path)
    if file_size < 6:
        raise ValueError(f"File too small to be a valid NSA archive: {abs_path}")

    entries: List[NsaEntry] = []
    comp_counts: Dict[str, int] = {}
    total_comp = 0
    total_orig = 0
    max_end = 0

    with open(abs_path, "rb") as f:
        entry_count, base_offset = struct.unpack(">HI", f.read(6))
        if base_offset > file_size:
            raise ValueError(
                f"Invalid NSA base_offset ({base_offset}) > file_size ({file_size}) in {abs_path}"
            )

        # Read entire header table in one shot for speed
        header_buf = f.read(max(0, base_offset - 6))
        pos = 0
        buf_len = len(header_buf)

        for idx in range(entry_count):
            nul = header_buf.find(b"\x00", pos)
            if nul == -1 or nul + 1 + 13 > buf_len:
                raise ValueError(
                    f"Truncated NSA header at entry {idx}/{entry_count} in {abs_path}"
                )
            name = _decode_nsa_filename(header_buf[pos:nul])
            pos = nul + 1
            comp_id, rel_off, comp_sz, orig_sz = struct.unpack(
                ">BIII", header_buf[pos : pos + 13]
            )
            pos += 13

            comp_name = NSA_COMPRESSION_NAMES.get(comp_id, f"unknown({comp_id})")
            abs_off = base_offset + rel_off
            end_off = abs_off + comp_sz
            if end_off > max_end:
                max_end = end_off

            comp_counts[comp_name] = comp_counts.get(comp_name, 0) + 1
            total_comp += comp_sz
            total_orig += orig_sz

            entries.append(
                NsaEntry(
                    filename=name,
                    compression_id=comp_id,
                    compression_type=comp_name,
                    relative_offset=rel_off,
                    absolute_offset=abs_off,
                    compressed_size=comp_sz,
                    original_size=orig_sz,
                )
            )

        header_end = 6 + pos
        header_valid = (header_end == base_offset) and (max_end <= file_size)

    return NsaArchiveInfo(
        path=abs_path,
        file_size=file_size,
        entry_count=entry_count,
        base_offset=base_offset,
        header_valid=header_valid,
        compression_counts=comp_counts,
        total_compressed_size=total_comp,
        total_original_size=total_orig,
        entries=entries,
    )


# ---------------------------------------------------------------------------
# Lossless ONScripter / Tyranor Android Package Exporter
# ---------------------------------------------------------------------------

def _file_fingerprint(path: str, full_hash: bool = False) -> Tuple[int, str, str]:
    """Return ``(size_bytes, hex_digest, mode)`` for lossless verification.

    Uses full SHA-256 for files <= 16 MiB (or when ``full_hash=True``), and
    head+middle+tail 1 MiB sampled SHA-256 for larger archives/videos.
    """
    size = os.path.getsize(path)
    h = hashlib.sha256()
    if full_hash or size <= _FULL_HASH_THRESHOLD:
        mode = "sha256"
        with open(path, "rb") as f:
            while True:
                buf = f.read(1024 * 1024)
                if not buf:
                    break
                h.update(buf)
    else:
        mode = "sha256-sampled"
        with open(path, "rb") as f:
            h.update(f.read(_SAMPLE_WINDOW))
            mid_off = max(0, (size // 2) - (_SAMPLE_WINDOW // 2))
            f.seek(mid_off)
            h.update(f.read(_SAMPLE_WINDOW))
            f.seek(max(0, size - _SAMPLE_WINDOW))
            h.update(f.read(_SAMPLE_WINDOW))
    return size, h.hexdigest(), mode


def _find_default_cjk_font(game_dir: str, explicit_font: Optional[str]) -> Optional[str]:
    if explicit_font:
        if not os.path.isfile(explicit_font):
            raise FileNotFoundError(f"Specified font file not found: {explicit_font}")
        return os.path.abspath(explicit_font)

    # Check if game directory already has a font
    for fn in sorted(os.listdir(game_dir)):
        fp = os.path.join(game_dir, fn)
        if os.path.isfile(fp) and os.path.splitext(fn)[1].lower() in (".ttf", ".otf"):
            return fp

    # Fall back to system CJK fonts
    for candidate in _DEFAULT_CJK_FONT_CANDIDATES:
        if os.path.isfile(candidate):
            return candidate
    return None


@dataclass
class OnsExportResult:
    """Summary of an exported ONScripter / Tyranor Android package."""

    game_dir: str
    output_dir: str
    game_name: str
    exported_files: List[str] = field(default_factory=list)
    excluded_backups: List[str] = field(default_factory=list)
    excluded_win_binaries: List[str] = field(default_factory=list)
    bundled_font: Optional[str] = None
    ons_cfg_path: str = ""
    readme_path: str = ""
    nscript_info: Optional[NscriptDecodeResult] = None
    nsa_archives: List[NsaArchiveInfo] = field(default_factory=list)
    effective_size_bytes: int = 0
    checksums: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    verified: bool = False
    verification_errors: List[str] = field(default_factory=list)
    warnings: List[str] = field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "game_dir": self.game_dir,
            "output_dir": self.output_dir,
            "game_name": self.game_name,
            "exported_files": list(self.exported_files),
            "excluded_backups": list(self.excluded_backups),
            "excluded_win_binaries": list(self.excluded_win_binaries),
            "bundled_font": self.bundled_font,
            "ons_cfg_path": self.ons_cfg_path,
            "readme_path": self.readme_path,
            "nscript_info": self.nscript_info.to_dict() if self.nscript_info else None,
            "nsa_archives": [a.to_dict() for a in self.nsa_archives],
            "effective_size_bytes": self.effective_size_bytes,
            "checksums": dict(self.checksums),
            "verified": self.verified,
            "verification_errors": list(self.verification_errors),
            "warnings": list(self.warnings),
        }


def _build_ons_cfg(
    nscript_info: Optional[NscriptDecodeResult],
    has_font: bool,
) -> str:
    enc = nscript_info.encoding if nscript_info else "gbk"
    ons_enc = "gbk" if enc.lower() in ("gbk", "cp936", "gb18030") else "sjis"
    width, height = (
        nscript_info.resolution
        if (nscript_info and nscript_info.resolution)
        else (800, 600)
    )
    lines = [
        "# Galaapk ONScripter / Tyranor Configuration",
        f"encoding={ons_enc}",
        f"resolution={width}x{height}",
        "fullscreen=1",
        "keep_aspect=1",
        "hw_decode=1",
    ]
    if has_font:
        lines.append("font=default.ttf")
    lines.append("")
    return "\n".join(lines)


def _build_readme_ons(result: OnsExportResult) -> str:
    lines: List[str] = [
        f"=== Galaapk ONScripter / Tyranor Android Package: {result.game_name} ===",
        "",
        "This package was exported LOSSLESSLY from the original PC NScripter directory.",
        "Original archives, scripts, audio, and video files were NOT modified or re-encoded.",
        "",
        "[Game Summary]",
        f"  Game Name      : {result.game_name}",
        f"  Effective Size : {result.effective_size_bytes / (1024 * 1024):.2f} MB",
    ]
    if result.nscript_info:
        ns = result.nscript_info
        lines.append(f"  Script Encoding: {ns.encoding} (replacements={ns.replacement_count})")
        if ns.caption:
            lines.append(f"  Caption        : {ns.caption}")
        if ns.versionstr:
            lines.append(f"  Version        : {ns.versionstr}")
        if ns.resolution:
            lines.append(f"  Resolution     : {ns.resolution[0]}x{ns.resolution[1]}")
    if result.bundled_font:
        lines.append(f"  Bundled Font   : default.ttf (from {os.path.basename(result.bundled_font)})")
    lines.append("")

    if result.nsa_archives:
        lines.append("[NSA Archives]")
        for arc in result.nsa_archives:
            comp_desc = ", ".join(
                f"{k}={v}" for k, v in sorted(arc.compression_counts.items())
            )
            lines.append(
                f"  - {os.path.basename(arc.path)}: {arc.entry_count} entries, "
                f"{arc.file_size / (1024 * 1024):.2f} MB, header_valid={arc.header_valid} ({comp_desc})"
            )
        lines.append("")

    if result.excluded_backups:
        lines.append("[Excluded Backup Archives]")
        for item in result.excluded_backups:
            lines.append(f"  - {item}")
        lines.append("")

    if result.excluded_win_binaries:
        lines.append("[Excluded Win32 Binaries]")
        for item in result.excluded_win_binaries:
            lines.append(f"  - {item}")
        lines.append("")

    lines.append("[Verified File Checksums]")
    lines.append(f"  Verification Status: {'PASSED' if result.verified else 'FAILED'}")
    for rel, info in sorted(result.checksums.items()):
        lines.append(
            f"  - {rel}: {info['size']} bytes | {info['mode']}={info['digest']}"
        )
    lines.append("")

    if result.warnings:
        lines.append("[Warnings]")
        for w in result.warnings:
            lines.append(f"  - {w}")
        lines.append("")

    lines.extend(
        [
            "[How to Play on Android]",
            "  1. Copy this entire folder to your Android device (e.g. /sdcard/ONS/<GameName>/).",
            "  2. Open with ONScripter-Plus, ONScripter-Jh, or Tyranor.",
            "  3. Select this folder; default.ttf and ons.cfg are already configured.",
            "",
        ]
    )
    return "\n".join(lines)


def _transfer_lossless(src: str, dst: str, use_hardlinks: bool) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(dst)), exist_ok=True)
    if os.path.exists(dst):
        os.remove(dst)
    if use_hardlinks:
        try:
            os.link(src, dst)
            return
        except OSError:
            pass
    shutil.copy2(src, dst)


def export_onscripter_package(
    game_dir: str,
    output_dir: str,
    *,
    font_path: Optional[str] = None,
    use_hardlinks: bool = False,
    verify_full_hash: bool = False,
    progress_cb: Optional[Callable[[str, float], None]] = None,
) -> OnsExportResult:
    """Export a clean, lossless ONScripter / Tyranor-ready Android package.

    - Excludes ``.7z``/``.rar``/``.zip`` backup archives and Win32 ``.exe``/``.dll``.
    - Preserves ``arc*.nsa``, ``nscript.dat``, movies (e.g. ``nar01.mpg``), and data files losslessly.
    - Bundles a CJK font as ``default.ttf``.
    - Writes ``ons.cfg`` and ``README_ONS.txt`` with verified checksums.
    - Never modifies anything inside ``game_dir``.
    """
    src_root = os.path.abspath(game_dir)
    dst_root = os.path.abspath(output_dir)

    if not os.path.isdir(src_root):
        raise FileNotFoundError(f"Game directory not found: {src_root}")
    if src_root == dst_root or dst_root.startswith(src_root + os.sep):
        raise ValueError("output_dir cannot be the same as or inside game_dir.")

    os.makedirs(dst_root, exist_ok=True)
    game_name = os.path.basename(src_root.rstrip("\\/"))
    result = OnsExportResult(
        game_dir=src_root,
        output_dir=dst_root,
        game_name=game_name,
    )

    if progress_cb:
        progress_cb("Scanning NScripter game directory...", 0.05)

    files_to_copy: List[Tuple[str, str]] = []
    has_existing_default_ttf = False

    for dp, _dns, fns in os.walk(src_root):
        for fn in sorted(fns):
            fp = os.path.join(dp, fn)
            rel = os.path.relpath(fp, src_root)
            rel_norm = rel.replace("\\", "/")
            ext = os.path.splitext(fn)[1].lower()

            if ext in BACKUP_ARCHIVE_EXTENSIONS or is_backup_archive(fn):
                result.excluded_backups.append(rel_norm)
                continue
            if ext in WIN_BINARY_EXTENSIONS:
                result.excluded_win_binaries.append(rel_norm)
                continue

            if rel_norm.lower() == "default.ttf":
                has_existing_default_ttf = True

            files_to_copy.append((fp, rel_norm))
            try:
                result.effective_size_bytes += os.path.getsize(fp)
            except OSError:
                pass

    # Inspect nscript.dat and .nsa archives read-only
    nscript_path = os.path.join(src_root, "nscript.dat")
    if os.path.isfile(nscript_path):
        try:
            result.nscript_info = decode_nscript_dat(nscript_path)
        except Exception as exc:
            result.warnings.append(f"Failed to decode nscript.dat metadata: {exc}")

    for fp, rel_norm in files_to_copy:
        if rel_norm.lower().endswith(".nsa"):
            try:
                result.nsa_archives.append(inspect_nsa_archive(fp))
            except Exception as exc:
                result.warnings.append(f"Failed to inspect {rel_norm}: {exc}")

    # Losslessly copy/hardlink all game files and verify each one
    total = max(1, len(files_to_copy))
    errors: List[str] = []

    for idx, (src_fp, rel_norm) in enumerate(files_to_copy):
        if progress_cb:
            progress_cb(f"Exporting {rel_norm}...", 0.1 + 0.7 * (idx / total))
        dst_fp = os.path.join(dst_root, rel_norm.replace("/", os.sep))
        _transfer_lossless(src_fp, dst_fp, use_hardlinks=use_hardlinks)
        result.exported_files.append(rel_norm)

        # Verify source == destination losslessly
        src_sz, src_dig, mode = _file_fingerprint(src_fp, full_hash=verify_full_hash)
        dst_sz, dst_dig, _ = _file_fingerprint(dst_fp, full_hash=verify_full_hash)
        if src_sz != dst_sz or src_dig != dst_dig:
            errors.append(
                f"Checksum mismatch for {rel_norm}: src=({src_sz}, {src_dig[:12]}) != dst=({dst_sz}, {dst_dig[:12]})"
            )
        result.checksums[rel_norm] = {
            "size": dst_sz,
            "digest": dst_dig,
            "mode": mode,
        }

    # Bundle CJK font as default.ttf if not already present
    if not has_existing_default_ttf:
        chosen_font = _find_default_cjk_font(src_root, font_path)
        if chosen_font:
            dst_font = os.path.join(dst_root, "default.ttf")
            shutil.copy2(chosen_font, dst_font)
            result.bundled_font = chosen_font
            fsz, fdig, fmode = _file_fingerprint(dst_font, full_hash=verify_full_hash)
            result.checksums["default.ttf"] = {
                "size": fsz,
                "digest": fdig,
                "mode": fmode,
            }
        else:
            result.warnings.append(
                "No CJK font found on system; please place a CJK TrueType font as default.ttf."
            )
    else:
        result.bundled_font = os.path.join(src_root, "default.ttf")

    # Write ons.cfg
    ons_cfg_path = os.path.join(dst_root, "ons.cfg")
    with open(ons_cfg_path, "w", encoding="utf-8", newline="\n") as f:
        f.write(_build_ons_cfg(result.nscript_info, has_font=bool(result.bundled_font)))
    result.ons_cfg_path = ons_cfg_path

    result.verification_errors = errors
    result.verified = len(errors) == 0

    # Write README_ONS.txt with verified checksums
    readme_path = os.path.join(dst_root, "README_ONS.txt")
    with open(readme_path, "w", encoding="utf-8", newline="\n") as f:
        f.write(_build_readme_ons(result))
    result.readme_path = readme_path

    if progress_cb:
        progress_cb("ONScripter export complete.", 1.0)

    return result
