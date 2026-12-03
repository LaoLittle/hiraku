"""Script text encoding auto-detection, XP3 inspection, and lossless conversion helpers.

Strictly preserves binary/image/audio/font/archive files untouched to guarantee
original asset quality.
"""
from __future__ import annotations

import dataclasses
import os
import struct
import zlib
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Tuple

from .detector import XP3_MAGIC
from .errors import PorterError


TEXT_SCRIPT_EXTENSIONS = frozenset(
    {
        ".tjs",
        ".ks",
        ".txt",
        ".ini",
        ".cfg",
        ".csv",
        ".tsv",
        ".xml",
        ".json",
        ".asd",
        ".func",
        ".ma",
        ".rpy",
        ".ns",
        ".lua",
    }
)

PROTECTED_BINARY_EXTENSIONS = frozenset(
    {
        # Images
        ".png",
        ".jpg",
        ".jpeg",
        ".bmp",
        ".tlg",
        ".webp",
        ".gif",
        ".dds",
        ".psd",
        ".ico",
        ".tif",
        ".tiff",
        # Audio
        ".ogg",
        ".wav",
        ".mp3",
        ".flac",
        ".opus",
        ".m4a",
        ".aac",
        ".wma",
        # Video
        ".mpg",
        ".mpeg",
        ".wmv",
        ".mp4",
        ".webm",
        ".avi",
        ".ogv",
        ".mkv",
        # Fonts
        ".ttf",
        ".ttc",
        ".otf",
        ".woff",
        ".woff2",
        # Executables / plugins / archives
        ".dll",
        ".exe",
        ".so",
        ".tpm",
        ".xp3",
        ".bin",
        ".dat",
        ".zip",
        ".apk",
        ".rpa",
        ".nsa",
        ".pck",
        ".pfs",
    }
)

_BINARY_MAGICS: Tuple[bytes, ...] = (
    b"\x89PNG\r\n\x1a\n",  # PNG
    b"\xff\xd8\xff",       # JPEG
    b"GIF87a",
    b"GIF89a",
    b"OggS",               # OGG
    b"RIFF",               # WAV / WEBP / AVI
    b"fLaC",               # FLAC
    b"ID3",                # MP3
    b"TLG5.0",             # KiriKiri TLG5
    b"TLG6.0",             # KiriKiri TLG6
    b"TLG0.0",             # KiriKiri TLG0
    b"XP3\r\n",            # XP3
    b"MZ",                 # PE exe/dll
    b"\x7fELF",            # ELF .so
    b"PK\x03\x04",         # ZIP/APK
    b"\x00\x01\x00\x00",   # TTF
    b"OTTO",               # OTF
    b"ttcf",               # TTC
)


@dataclass
class EncodingResult:
    """Detected encoding metadata for a single script file."""

    path: str
    source: str  # "filesystem" or archive filename e.g. "data.xp3"
    encoding: str
    has_bom: bool = False
    confidence: float = 0.0
    sample_ok: bool = True
    error: Optional[str] = None

    def to_dict(self) -> Dict[str, Any]:
        return dataclasses.asdict(self)


@dataclass
class EncodingScanReport:
    """Aggregated encoding analysis for a game directory (and its XP3 archives)."""

    root_dir: str
    files_scanned: int = 0
    encoding_counts: Dict[str, int] = field(default_factory=dict)
    results: List[EncodingResult] = field(default_factory=list)
    mismatches: List[str] = field(default_factory=list)
    primary_encoding: str = "unknown"

    def to_dict(self) -> Dict[str, Any]:
        return {
            "root_dir": self.root_dir,
            "files_scanned": self.files_scanned,
            "encoding_counts": dict(self.encoding_counts),
            "primary_encoding": self.primary_encoding,
            "mismatches": list(self.mismatches),
            "results": [r.to_dict() for r in self.results],
        }


def is_text_script_path(path: str) -> bool:
    """Return True if path has a known text/script file extension."""
    ext = os.path.splitext(path)[1].lower()
    return ext in TEXT_SCRIPT_EXTENSIONS


def is_protected_binary(path: str, data: Optional[bytes] = None) -> bool:
    """Return True if path or byte content is a protected binary/media file."""
    ext = os.path.splitext(path)[1].lower()
    if ext in PROTECTED_BINARY_EXTENSIONS:
        return True
    if data:
        for magic in _BINARY_MAGICS:
            if data.startswith(magic):
                return True
        # UTF-16 with BOM is text, not binary
        if data.startswith((b"\xff\xfe", b"\xfe\xff", b"\xef\xbb\xbf")):
            return False
        # Non-UTF-16 data containing NUL bytes is treated as binary
        sample = data[:4096]
        if b"\x00" in sample:
            # Check if it's BOM-less UTF-16LE/BE (high proportion of alternating NULs)
            if not _looks_like_bomless_utf16(sample):
                return True
    return False


def _looks_like_bomless_utf16(sample: bytes) -> Optional[str]:
    if len(sample) < 4 or len(sample) % 2 != 0:
        return None
    even_zeros = sum(1 for b in sample[0::2] if b == 0)
    odd_zeros = sum(1 for b in sample[1::2] if b == 0)
    pairs = len(sample) // 2
    if odd_zeros / pairs > 0.3 and even_zeros / pairs < 0.05:
        try:
            sample.decode("utf-16-le")
            return "utf-16-le"
        except UnicodeDecodeError:
            return None
    if even_zeros / pairs > 0.3 and odd_zeros / pairs < 0.05:
        try:
            sample.decode("utf-16-be")
            return "utf-16-be"
        except UnicodeDecodeError:
            return None
    return None


def _score_cp932_vs_gbk(sjis_text: str, gbk_text: str) -> Tuple[int, int]:
    """Compare decoded cp932 vs gbk candidates and return (cp932_score, gbk_score).

    Fullwidth Hiragana/Katakana strongly indicate Shift-JIS (cp932).
    GBK bytes mis-decoded as cp932 frequently produce stray halfwidth katakana
    (0xA1-0xDF -> U+FF61-U+FF9F) or rare symbols, whereas clean GBK decodes to
    common CJK ideographs and fullwidth punctuation.
    """
    sjis_kana = 0
    sjis_hw_kana = 0
    sjis_cjk = 0
    for ch in sjis_text:
        cp = ord(ch)
        if 0x3041 <= cp <= 0x3096 or 0x30A1 <= cp <= 0x30FA or cp == 0x30FC:
            sjis_kana += 1
        elif 0xFF61 <= cp <= 0xFF9F:
            sjis_hw_kana += 1
        elif 0x4E00 <= cp <= 0x9FFF:
            sjis_cjk += 1

    gbk_cjk = 0
    gbk_punct = 0
    gbk_kana = 0
    gbk_noise = 0
    for ch in gbk_text:
        cp = ord(ch)
        if 0x4E00 <= cp <= 0x9FFF:
            gbk_cjk += 1
        elif 0x3000 <= cp <= 0x303F or 0xFF01 <= cp <= 0xFF5E:
            gbk_punct += 1
        elif 0x3041 <= cp <= 0x30FA:
            gbk_kana += 1
        elif 0xFF61 <= cp <= 0xFF9F or 0xE000 <= cp <= 0xF8FF or 0x2500 <= cp <= 0x257F:
            gbk_noise += 1

    cp932_score = sjis_kana * 5 + sjis_cjk - sjis_hw_kana * 6
    gbk_score = gbk_cjk * 2 + gbk_punct + gbk_kana - gbk_noise * 4
    return cp932_score, gbk_score


def detect_bytes_encoding(data: bytes) -> Tuple[str, bool, float]:
    """Detect text encoding of raw bytes.

    Returns:
        (encoding_name, has_bom, confidence)
        Possible encodings: "utf-16-le", "utf-16-be", "utf-8-sig", "utf-8",
        "cp932" (Shift-JIS), "gbk" (CP936), "ascii", "binary", "unknown".
    """
    if not data:
        return "ascii", False, 1.0

    # 1. Explicit BOM checks
    if data.startswith(b"\xff\xfe"):
        return "utf-16-le", True, 1.0
    if data.startswith(b"\xfe\xff"):
        return "utf-16-be", True, 1.0
    if data.startswith(b"\xef\xbb\xbf"):
        return "utf-8-sig", True, 1.0

    # 2. Binary magic headers
    for magic in _BINARY_MAGICS:
        if data.startswith(magic):
            return "binary", False, 1.0

    # 3. BOM-less UTF-16 or raw binary NUL check
    sample = data[:65536]
    if b"\x00" in sample:
        u16 = _looks_like_bomless_utf16(sample[: len(sample) - (len(sample) % 2)])
        if u16:
            return u16, False, 0.85
        return "binary", False, 1.0

    # 4. Pure ASCII
    try:
        sample.decode("ascii")
        return "ascii", False, 1.0
    except UnicodeDecodeError:
        pass

    # 5. Strict UTF-8 (multibyte UTF-8 rarely collides accidentally with Shift-JIS/GBK)
    try:
        sample.decode("utf-8")
        return "utf-8", False, 0.96
    except UnicodeDecodeError:
        pass

    # 6. Compare Shift-JIS (cp932) vs GBK (cp936)
    sjis_text: Optional[str] = None
    gbk_text: Optional[str] = None
    try:
        sjis_text = sample.decode("cp932")
    except UnicodeDecodeError:
        pass
    try:
        gbk_text = sample.decode("gbk")
    except UnicodeDecodeError:
        pass

    if sjis_text is not None and gbk_text is None:
        return "cp932", False, 0.92
    if gbk_text is not None and sjis_text is None:
        return "gbk", False, 0.92

    if sjis_text is not None and gbk_text is not None:
        cp932_score, gbk_score = _score_cp932_vs_gbk(sjis_text, gbk_text)
        if cp932_score > gbk_score:
            return "cp932", False, 0.85
        if gbk_score > cp932_score:
            return "gbk", False, 0.85
        return "cp932", False, 0.70

    return "unknown", False, 0.0


def scan_xp3_encodings(
    xp3_path: str,
    max_files: int = 200,
    max_sample_bytes: int = 32768,
) -> List[EncodingResult]:
    """Read-only scan of text script encodings inside an unencrypted XP3 archive."""
    results: List[EncodingResult] = []
    archive_name = os.path.basename(xp3_path)

    try:
        with open(xp3_path, "rb") as f:
            magic = f.read(11)
            if magic != XP3_MAGIC:
                return [
                    EncodingResult(
                        path=archive_name,
                        source=archive_name,
                        encoding="unknown",
                        sample_ok=False,
                        error=f"Non-standard XP3 magic: {magic!r}",
                    )
                ]
            idx_off = struct.unpack("<Q", f.read(8))[0]
            f.seek(idx_off)
            flags = struct.unpack("<B", f.read(1))[0]
            if flags == 0x80:
                _sz = struct.unpack("<Q", f.read(8))[0]
                real_off = struct.unpack("<Q", f.read(8))[0]
                f.seek(real_off)
                flags = struct.unpack("<B", f.read(1))[0]
            if flags & 1:
                csz, _usz = struct.unpack("<QQ", f.read(16))
                raw = zlib.decompress(f.read(csz))
            else:
                usz = struct.unpack("<Q", f.read(8))[0]
                raw = f.read(usz)

            pos = 0
            while pos + 12 <= len(raw) and len(results) < max_files:
                tag = raw[pos : pos + 4]
                clen = struct.unpack("<Q", raw[pos + 4 : pos + 12])[0]
                chunk = raw[pos + 12 : pos + 12 + clen]
                pos += 12 + clen
                if tag != b"File":
                    continue

                entry_name = ""
                is_encrypted = False
                segments: List[Tuple[int, int, int, int]] = []
                p2 = 0
                while p2 + 12 <= len(chunk):
                    t2 = chunk[p2 : p2 + 4]
                    l2 = struct.unpack("<Q", chunk[p2 + 4 : p2 + 12])[0]
                    c2 = chunk[p2 + 12 : p2 + 12 + l2]
                    p2 += 12 + l2
                    if t2 == b"info" and len(c2) >= 22:
                        eflag = struct.unpack("<I", c2[0:4])[0]
                        is_encrypted = bool(eflag & 0x80000000)
                        name_chars = struct.unpack("<H", c2[20:22])[0]
                        name_bytes = c2[22 : 22 + name_chars * 2]
                        entry_name = name_bytes.decode("utf-16-le", errors="replace")
                    elif t2 == b"segm":
                        sp = 0
                        while sp + 28 <= len(c2):
                            sflags, soff, sorig, scomp = struct.unpack(
                                "<IQQQ", c2[sp : sp + 28]
                            )
                            segments.append((sflags, soff, sorig, scomp))
                            sp += 28

                if not entry_name or not is_text_script_path(entry_name):
                    continue
                if is_encrypted:
                    results.append(
                        EncodingResult(
                            path=entry_name,
                            source=archive_name,
                            encoding="encrypted",
                            sample_ok=False,
                            error="XP3 entry is marked encrypted",
                        )
                    )
                    continue

                buf = bytearray()
                try:
                    for sflags, soff, _sorig, scomp in segments:
                        f.seek(soff)
                        if sflags & 1:
                            seg_data = zlib.decompress(f.read(scomp))
                        else:
                            to_read = min(scomp, max_sample_bytes - len(buf))
                            seg_data = f.read(max(0, to_read))
                        buf.extend(seg_data)
                        if len(buf) >= max_sample_bytes:
                            break
                    enc, has_bom, conf = detect_bytes_encoding(bytes(buf[:max_sample_bytes]))
                    results.append(
                        EncodingResult(
                            path=entry_name,
                            source=archive_name,
                            encoding=enc,
                            has_bom=has_bom,
                            confidence=conf,
                            sample_ok=(enc not in ("unknown", "binary")),
                        )
                    )
                except Exception as exc:
                    results.append(
                        EncodingResult(
                            path=entry_name,
                            source=archive_name,
                            encoding="unknown",
                            sample_ok=False,
                            error=str(exc),
                        )
                    )
    except Exception as exc:
        results.append(
            EncodingResult(
                path=archive_name,
                source=archive_name,
                encoding="unknown",
                sample_ok=False,
                error=str(exc),
            )
        )
    return results


def scan_directory_encodings(
    root_dir: str,
    include_xp3: bool = True,
    max_xp3_scripts: int = 200,
) -> EncodingScanReport:
    """Scan loose script files (and optionally XP3 archives) in root_dir for encodings."""
    abs_root = os.path.abspath(root_dir)
    if not os.path.isdir(abs_root):
        raise PorterError(
            code="E1001",
            reason=f"Directory not found for encoding scan: {abs_root}",
        )

    report = EncodingScanReport(root_dir=abs_root)
    xp3_paths: List[str] = []

    for dp, _dns, fns in os.walk(abs_root):
        for fn in sorted(fns):
            fp = os.path.join(dp, fn)
            rel = os.path.relpath(fp, abs_root).replace("\\", "/")
            ext = os.path.splitext(fn)[1].lower()
            if ext == ".xp3":
                xp3_paths.append(fp)
                continue
            if not is_text_script_path(fn):
                continue
            try:
                with open(fp, "rb") as f:
                    sample = f.read(65536)
                enc, has_bom, conf = detect_bytes_encoding(sample)
                report.results.append(
                    EncodingResult(
                        path=rel,
                        source="filesystem",
                        encoding=enc,
                        has_bom=has_bom,
                        confidence=conf,
                        sample_ok=(enc not in ("unknown", "binary")),
                    )
                )
            except Exception as exc:
                report.results.append(
                    EncodingResult(
                        path=rel,
                        source="filesystem",
                        encoding="unknown",
                        sample_ok=False,
                        error=str(exc),
                    )
                )

    if include_xp3:
        remaining = max_xp3_scripts
        for xp in sorted(xp3_paths):
            if remaining <= 0:
                break
            xp_res = scan_xp3_encodings(xp, max_files=remaining)
            report.results.extend(xp_res)
            remaining -= len(xp_res)

    counts: Dict[str, int] = {}
    for item in report.results:
        counts[item.encoding] = counts.get(item.encoding, 0) + 1
    report.files_scanned = len(report.results)
    report.encoding_counts = counts

    # Determine primary non-ASCII encoding (or ASCII if all ASCII)
    non_ascii = {
        k: v
        for k, v in counts.items()
        if k not in ("ascii", "unknown", "binary", "encrypted")
    }
    if non_ascii:
        report.primary_encoding = max(non_ascii.items(), key=lambda kv: kv[1])[0]
    elif counts.get("ascii", 0) > 0:
        report.primary_encoding = "ascii"
    else:
        report.primary_encoding = "unknown"

    # Mismatch / compatibility diagnostics
    if "cp932" in counts and "gbk" in counts:
        report.mismatches.append(
            f"Mixed legacy encodings detected: cp932/Shift-JIS ({counts['cp932']}) "
            f"and gbk/CP936 ({counts['gbk']}); verify patch scripts vs base game scripts."
        )
    if counts.get("gbk", 0) > 0:
        report.mismatches.append(
            f"{counts['gbk']} script(s) use GBK/CP936; Android KiriKiri runtimes default to "
            "Shift-JIS or UTF-16LE, so GBK scripts may display mojibake unless converted to UTF-16LE BOM."
        )
    if counts.get("unknown", 0) > 0:
        report.mismatches.append(
            f"{counts['unknown']} script(s) could not be cleanly decoded."
        )
    if counts.get("encrypted", 0) > 0:
        report.mismatches.append(
            f"{counts['encrypted']} XP3 script(s) are encrypted and could not be inspected."
        )

    return report


def _normalize_target_encoding(target_encoding: str) -> str:
    low = target_encoding.strip().lower().replace("_", "-")
    if low in ("utf-16", "utf16", "utf-16-le-bom", "utf16le-bom", "krkr"):
        return "utf-16-le-bom"
    if low in ("utf-16-be-bom", "utf16be-bom"):
        return "utf-16-be-bom"
    if low in ("utf-8-sig", "utf8-bom", "utf-8-bom"):
        return "utf-8-sig"
    if low in ("utf-8", "utf8"):
        return "utf-8"
    if low in ("cp932", "shift-jis", "shift_jis", "sjis"):
        return "cp932"
    if low in ("gbk", "cp936", "gb2312", "gb18030"):
        return "gbk"
    return low


def convert_text_bytes(
    data: bytes,
    target_encoding: str = "utf-16",
    source_encoding: Optional[str] = None,
) -> Tuple[bytes, str]:
    """Losslessly convert text bytes to target_encoding with round-trip verification.

    Refuses binary data and raises PorterError("E3002") on any decode/encode failure.
    Returns (converted_bytes, detected_source_encoding).
    """
    detected_enc, _has_bom, _conf = detect_bytes_encoding(data)
    if detected_enc == "binary":
        raise PorterError(
            code="E3002",
            reason="Refused to convert binary data; only plain text scripts may be converted.",
        )

    src_enc = source_encoding or detected_enc
    if src_enc in ("unknown", "binary", "encrypted"):
        raise PorterError(
            code="E3001",
            reason=f"Cannot decode text with unknown source encoding '{src_enc}'.",
        )

    # Decode strictly (no 'replace' or 'ignore' — strictly lossless)
    try:
        if src_enc == "utf-16-le" and data.startswith(b"\xff\xfe"):
            text = data[2:].decode("utf-16-le")
        elif src_enc == "utf-16-be" and data.startswith(b"\xfe\xff"):
            text = data[2:].decode("utf-16-be")
        else:
            text = data.decode(src_enc)
    except Exception as exc:
        raise PorterError(
            code="E3002",
            reason=f"Failed to decode text using '{src_enc}': {exc}",
            details={"source_encoding": src_enc},
        ) from exc

    norm_target = _normalize_target_encoding(target_encoding)
    try:
        if norm_target == "utf-16-le-bom":
            out = b"\xff\xfe" + text.encode("utf-16-le")
            roundtrip = out[2:].decode("utf-16-le")
        elif norm_target == "utf-16-be-bom":
            out = b"\xfe\xff" + text.encode("utf-16-be")
            roundtrip = out[2:].decode("utf-16-be")
        else:
            out = text.encode(norm_target)
            roundtrip = out.decode(norm_target)
    except Exception as exc:
        raise PorterError(
            code="E3002",
            reason=f"Failed to encode text into '{target_encoding}': {exc}",
            details={"source_encoding": src_enc, "target_encoding": target_encoding},
        ) from exc

    if roundtrip != text:
        raise PorterError(
            code="E3002",
            reason=f"Lossless round-trip verification failed for '{src_enc}' -> '{target_encoding}'.",
        )

    return out, src_enc


def convert_text_file_lossless(
    src_path: str,
    dst_path: str,
    target_encoding: str = "utf-16",
    source_encoding: Optional[str] = None,
) -> EncodingResult:
    """Losslessly convert a single text script file, strictly refusing binary/media files."""
    if not os.path.isfile(src_path):
        raise PorterError(
            code="E3003",
            reason=f"Source script file not found: {src_path}",
        )
    with open(src_path, "rb") as f:
        raw = f.read()

    if is_protected_binary(src_path, raw):
        raise PorterError(
            code="E3002",
            reason=f"Refused to convert protected binary/media file: {os.path.basename(src_path)}",
            details={"path": src_path},
        )

    converted, used_src = convert_text_bytes(
        raw, target_encoding=target_encoding, source_encoding=source_encoding
    )

    abs_dst = os.path.abspath(dst_path)
    parent = os.path.dirname(abs_dst)
    if parent:
        os.makedirs(parent, exist_ok=True)
    tmp_path = abs_dst + ".tmp"
    with open(tmp_path, "wb") as f:
        f.write(converted)
    os.replace(tmp_path, abs_dst)

    norm_target = _normalize_target_encoding(target_encoding)
    return EncodingResult(
        path=abs_dst,
        source=used_src,
        encoding=norm_target,
        has_bom=norm_target in ("utf-16-le-bom", "utf-16-be-bom", "utf-8-sig"),
        confidence=1.0,
        sample_ok=True,
    )
