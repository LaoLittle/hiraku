"""KiriKiri2/Z XP3 encryption probing and non-destructive streaming decryption framework.

Supports inspecting XP3 archive protection schemes, probing common standard
KiriKiri2 XOR filters (including advisory 0x80000000 protected-flag-only
archives), and streaming an encrypted XP3 into a clean unencrypted XP3
without modifying the source archive on disk.
"""
from __future__ import annotations

import inspect
import os
import struct
import zlib
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, List, Optional, Tuple, Union


XP3_MAGIC = b"XP3\r\n \n\x1a\x8b\x67\x01"
XP3_FILE_PROTECTED_FLAG = 0x80000000


# ---------------------------------------------------------------------------
# Filter Framework
# ---------------------------------------------------------------------------

class Xp3Filter(ABC):
    """Abstract base class for XP3 payload decryption filters."""

    name: str = "base"

    @abstractmethod
    def decrypt(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        """Decrypt a chunk of payload bytes at logical file `offset`."""

    def __call__(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        return self.decrypt(data, offset, adler32, filename)


class NoOpFilter(Xp3Filter):
    """Identity filter for archives that only set the 0x80000000 advisory flag."""

    name: str = "noop"

    def decrypt(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        return data


class SimpleXorFilter(Xp3Filter):
    """Constant single-byte XOR filter."""

    def __init__(self, key: int) -> None:
        self.key = key & 0xFF
        self.name = f"simple_xor(0x{self.key:02x})"

    def decrypt(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        k = self.key
        if k == 0 or not data:
            return data
        return bytes(b ^ k for b in data)


class Adler32XorFilter(Xp3Filter):
    """Standard KiriKiri2 XOR-with-Adler32 filter.

    Uses ``((adler32 >> shift) & byte_mask)`` as the per-file XOR key, with
    an optional ``fallback_key`` when the derived byte is zero.
    """

    def __init__(
        self,
        shift: int = 0,
        byte_mask: int = 0xFF,
        fallback_key: int = 0,
    ) -> None:
        self.shift = shift
        self.byte_mask = byte_mask & 0xFF
        self.fallback_key = fallback_key & 0xFF
        self.name = f"adler32_xor(shift={self.shift})"

    def decrypt(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        if not data:
            return data
        k = ((adler32 & 0xFFFFFFFF) >> self.shift) & self.byte_mask
        if k == 0 and self.fallback_key:
            k = self.fallback_key
        if k == 0:
            return data
        return bytes(b ^ k for b in data)


class MasterKeyFilter(Xp3Filter):
    """Classic KiriKiri2 master_key / secondary_key XOR filter.

    Derives a per-file XOR byte from ``adler32 ^ master_key`` by folding all
    four bytes together. When ``secondary_key`` is non-zero, byte 0 of the
    file (``offset == 0``) is XORed with ``(secondary_key ^ (adler32 & 0xFF)) & 0xFF``
    and remaining bytes use the folded master key.
    """

    def __init__(self, master_key: int, secondary_key: int = 0) -> None:
        self.master_key = master_key & 0xFFFFFFFF
        self.secondary_key = secondary_key & 0xFFFFFFFF
        self.name = (
            f"master_key(0x{self.master_key:08x}, 0x{self.secondary_key:08x})"
        )

    def _derive_keys(self, adler32: int) -> Tuple[int, int]:
        mixed = (adler32 ^ self.master_key) & 0xFFFFFFFF
        body_key = (
            ((mixed >> 24) ^ (mixed >> 16) ^ (mixed >> 8) ^ mixed) & 0xFF
        )
        if body_key == 0:
            body_key = (self.secondary_key & 0xFF) or (self.master_key & 0xFF)
        if self.secondary_key:
            head_key = (self.secondary_key ^ (adler32 & 0xFF)) & 0xFF
        else:
            head_key = body_key
        return head_key, body_key

    def decrypt(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        if not data:
            return data
        head_key, body_key = self._derive_keys(adler32)
        out = bytearray(b ^ body_key for b in data)
        if offset == 0 and head_key != body_key:
            out[0] = data[0] ^ head_key
        return bytes(out)


class CallableFilter(Xp3Filter):
    """Adapter wrapping a user-provided callable into an ``Xp3Filter``."""

    def __init__(self, fn: Callable[..., bytes], name: str = "custom") -> None:
        self._fn = fn
        self.name = name
        try:
            sig = inspect.signature(fn)
            params = [
                p
                for p in sig.parameters.values()
                if p.kind
                in (
                    inspect.Parameter.POSITIONAL_ONLY,
                    inspect.Parameter.POSITIONAL_OR_KEYWORD,
                )
            ]
            has_varargs = any(
                p.kind == inspect.Parameter.VAR_POSITIONAL
                for p in sig.parameters.values()
            )
            self._arity = 4 if has_varargs else len(params)
        except (TypeError, ValueError):
            self._arity = 4

    def decrypt(
        self,
        data: bytes,
        offset: int,
        adler32: int,
        filename: str = "",
    ) -> bytes:
        if self._arity <= 1:
            return self._fn(data)
        if self._arity == 2:
            return self._fn(data, offset)
        if self._arity == 3:
            return self._fn(data, offset, adler32)
        return self._fn(data, offset, adler32, filename)


DecryptFnLike = Union[Xp3Filter, Callable[..., bytes], None]


def _coerce_filter(decrypt_fn: DecryptFnLike) -> Xp3Filter:
    if decrypt_fn is None:
        return NoOpFilter()
    if isinstance(decrypt_fn, Xp3Filter):
        return decrypt_fn
    if callable(decrypt_fn):
        fn_name = getattr(decrypt_fn, "__name__", "custom")
        return CallableFilter(decrypt_fn, name=fn_name)
    raise TypeError(f"decrypt_fn must be Xp3Filter, callable, or None; got {type(decrypt_fn)!r}")


# ---------------------------------------------------------------------------
# XP3 Low-Level Index Parsing
# ---------------------------------------------------------------------------

@dataclass
class _Xp3Segment:
    flags: int
    offset: int
    orig_size: int
    comp_size: int


@dataclass
class _Xp3Entry:
    name: str
    info_flags: int
    orig_size: int
    comp_size: int
    adler32: int
    segments: List[_Xp3Segment] = field(default_factory=list)
    extra_chunks: List[Tuple[bytes, bytes]] = field(default_factory=list)

    @property
    def is_protected(self) -> bool:
        return bool(self.info_flags & XP3_FILE_PROTECTED_FLAG)


def _read_xp3_index(
    fp,
) -> Tuple[List[_Xp3Entry], Optional[str], Optional[str]]:
    """Parse an XP3 archive's index from an open binary file object.

    Returns:
        (entries, custom_protection, custom_chunk_tag)
    """
    fp.seek(0)
    magic = fp.read(11)
    if magic != XP3_MAGIC:
        raise ValueError(f"Invalid XP3 magic: {magic!r}")

    idx_off = struct.unpack("<Q", fp.read(8))[0]
    fp.seek(idx_off)
    flags = struct.unpack("<B", fp.read(1))[0]
    if flags == 0x80:
        _sz = struct.unpack("<Q", fp.read(8))[0]
        real_off = struct.unpack("<Q", fp.read(8))[0]
        fp.seek(real_off)
        flags = struct.unpack("<B", fp.read(1))[0]

    if flags & 1:
        csz, _usz = struct.unpack("<QQ", fp.read(16))
        raw = zlib.decompress(fp.read(csz))
    else:
        usz = struct.unpack("<Q", fp.read(8))[0]
        raw = fp.read(usz)

    entries: List[_Xp3Entry] = []
    custom_protection: Optional[str] = None
    custom_chunk: Optional[str] = None

    pos = 0
    while pos + 12 <= len(raw):
        tag = raw[pos : pos + 4]
        clen = struct.unpack("<Q", raw[pos + 4 : pos + 12])[0]
        chunk = raw[pos + 12 : pos + 12 + clen]
        pos += 12 + clen

        if tag == b"Hxv4":
            custom_protection = "hxv4"
            custom_chunk = "Hxv4"
            continue
        if tag != b"File":
            tag_str = tag.decode("ascii", errors="replace")
            if tag not in (b"time", b"adlr", b"segm", b"info") and custom_protection is None:
                custom_protection = f"custom:{tag_str}"
                custom_chunk = tag_str
            continue

        info_flags = 0
        orig_size = 0
        comp_size = 0
        name = ""
        adler = 0
        segments: List[_Xp3Segment] = []
        extra_chunks: List[Tuple[bytes, bytes]] = []

        p2 = 0
        while p2 + 12 <= len(chunk):
            t2 = chunk[p2 : p2 + 4]
            l2 = struct.unpack("<Q", chunk[p2 + 4 : p2 + 12])[0]
            c2 = chunk[p2 + 12 : p2 + 12 + l2]
            p2 += 12 + l2

            if t2 == b"info" and len(c2) >= 22:
                info_flags, orig_size, comp_size, nlen = struct.unpack("<IQQH", c2[:22])
                end_n = 22 + nlen * 2
                if end_n <= len(c2):
                    name = c2[22:end_n].decode("utf-16-le", errors="replace")
            elif t2 == b"segm":
                for soff in range(0, len(c2) - (len(c2) % 28), 28):
                    sf, seg_off, s_osz, s_csz = struct.unpack("<IQQQ", c2[soff : soff + 28])
                    segments.append(_Xp3Segment(sf, seg_off, s_osz, s_csz))
            elif t2 == b"adlr" and len(c2) >= 4:
                adler = struct.unpack("<I", c2[:4])[0]
            else:
                extra_chunks.append((t2, c2))

        entries.append(
            _Xp3Entry(
                name=name,
                info_flags=info_flags,
                orig_size=orig_size,
                comp_size=comp_size,
                adler32=adler,
                segments=segments,
                extra_chunks=extra_chunks,
            )
        )

    return entries, custom_protection, custom_chunk


def _read_entry_raw_payload(fp, entry: _Xp3Entry, max_bytes: Optional[int] = None) -> bytes:
    """Read and zlib-decompress an entry's segment payload (before XP3 filter decryption)."""
    buf = bytearray()
    for seg in entry.segments:
        fp.seek(seg.offset)
        if seg.flags & 1:
            compressed = fp.read(seg.comp_size)
            data = zlib.decompress(compressed)
        else:
            to_read = seg.comp_size
            if max_bytes is not None:
                rem = max_bytes - len(buf)
                if rem <= 0:
                    break
                to_read = min(to_read, rem)
            data = fp.read(to_read)
        buf += data
        if max_bytes is not None and len(buf) >= max_bytes:
            return bytes(buf[:max_bytes])
    return bytes(buf)


# ---------------------------------------------------------------------------
# Magic Validation & Probing
# ---------------------------------------------------------------------------

KNOWN_BINARY_MAGICS: Dict[str, Tuple[bytes, ...]] = {
    ".bmp": (b"BM",),
    ".png": (b"\x89PNG\r\n\x1a\n",),
    ".ogg": (b"OggS",),
    ".jpg": (b"\xff\xd8\xff",),
    ".jpeg": (b"\xff\xd8\xff",),
    ".wav": (b"RIFF",),
    ".tlg": (b"TLG5.0", b"TLG6.0", b"TLG0.0"),
}

TEXT_EXTENSIONS = frozenset({".tjs", ".ks", ".ini", ".txt", ".csv", ".xml", ".json", ".func"})


def _looks_like_text(data: bytes) -> bool:
    """Heuristic check for UTF-16LE/BE, UTF-8, or Shift-JIS/ASCII script text."""
    if not data:
        return False
    if data.startswith((b"\xff\xfe", b"\xfe\xff", b"\xef\xbb\xbf")):
        return True
    sample = data[: min(len(data), 256)]
    # Reject NUL-heavy binary unless it looks like UTF-16 without BOM
    nul_count = sample.count(0)
    if nul_count > len(sample) * 0.1:
        # Check UTF-16LE ASCII pattern (every odd byte is 0x00)
        even_ascii = sum(1 for b in sample[0::2] if 0x09 <= b <= 0x7E)
        odd_zero = sum(1 for b in sample[1::2] if b == 0)
        if len(sample) >= 8 and odd_zero >= len(sample) // 3 and even_ascii >= len(sample) // 3:
            return True
        return False
    # Check printable ASCII / whitespace / high bytes (Shift-JIS / UTF-8)
    bad_ctrl = sum(
        1 for b in sample if b < 0x20 and b not in (0x09, 0x0A, 0x0D)
    )
    return bad_ctrl <= max(1, len(sample) // 32)


def _matches_expected_magic(filename: str, data: bytes) -> bool:
    ext = os.path.splitext(filename)[1].lower()
    if ext in KNOWN_BINARY_MAGICS:
        return any(data.startswith(m) for m in KNOWN_BINARY_MAGICS[ext])
    if ext in TEXT_EXTENSIONS:
        return _looks_like_text(data)
    return False


def _select_probe_samples(entries: List[_Xp3Entry], limit: int = 5) -> List[_Xp3Entry]:
    """Pick the best encrypted entries for magic + Adler32 probing."""
    protected = [e for e in entries if e.is_protected and e.segments and e.orig_size > 0]
    if not protected:
        return []

    def _priority(e: _Xp3Entry) -> Tuple[int, int]:
        bn = os.path.basename(e.name.replace("\\", "/")).lower()
        ext = os.path.splitext(bn)[1]
        size_penalty = 0 if e.orig_size <= 4 * 1024 * 1024 else 1
        if ext in (".bmp", ".png", ".ogg", ".jpg", ".jpeg", ".tlg"):
            return (0 + size_penalty * 10, e.orig_size)
        if bn == "startup.tjs":
            return (1 + size_penalty * 10, e.orig_size)
        if ext in (".tjs", ".ks"):
            return (2 + size_penalty * 10, e.orig_size)
        if ext in TEXT_EXTENSIONS:
            return (3 + size_penalty * 10, e.orig_size)
        return (9 + size_penalty * 10, e.orig_size)

    ranked = sorted(protected, key=_priority)
    # Prefer diversity of extensions when possible
    chosen: List[_Xp3Entry] = []
    seen_exts: set[str] = set()
    for e in ranked:
        ext = os.path.splitext(e.name)[1].lower()
        if ext not in seen_exts:
            chosen.append(e)
            seen_exts.add(ext)
            if len(chosen) >= limit:
                return chosen
    for e in ranked:
        if e not in chosen:
            chosen.append(e)
            if len(chosen) >= limit:
                break
    return chosen


@dataclass
class Xp3ProbeResult:
    """Detailed diagnosis returned by ``probe_xp3_encryption``."""

    xp3_path: str
    total_files: int = 0
    encrypted_files: int = 0
    protection: str = "plain"
    decrypted_ok: bool = False
    filter_name: Optional[str] = None
    suggested_filter: Optional[Xp3Filter] = field(default=None, repr=False)
    needs_exe_key_extraction: bool = False
    sample_file: Optional[str] = None
    sample_magic_ok: bool = False
    sample_adler32_ok: bool = False
    verified_samples: int = 0
    notes: List[str] = field(default_factory=list)
    error: Optional[str] = None

    def to_dict(self) -> Dict[str, Any]:
        return {
            "xp3_path": self.xp3_path,
            "total_files": self.total_files,
            "encrypted_files": self.encrypted_files,
            "protection": self.protection,
            "decrypted_ok": self.decrypted_ok,
            "filter_name": self.filter_name,
            "needs_exe_key_extraction": self.needs_exe_key_extraction,
            "sample_file": self.sample_file,
            "sample_magic_ok": self.sample_magic_ok,
            "sample_adler32_ok": self.sample_adler32_ok,
            "verified_samples": self.verified_samples,
            "notes": list(self.notes),
            "error": self.error,
        }


def probe_xp3_encryption(
    xp3_path: str,
    extra_filters: Optional[List[Xp3Filter]] = None,
) -> Xp3ProbeResult:
    """Inspect an XP3 archive and automatically probe standard KiriKiri2 XOR schemes.

    Validates decrypted candidates against file magic headers (BMP ``BM``,
    PNG ``\\x89PNG``, OGG ``OggS``, JPEG ``\\xff\\xd8\\xff``, UTF-16 BOM
    ``\\xff\\xfe`` / script text) and per-entry Adler-32 checksums.
    """
    result = Xp3ProbeResult(xp3_path=os.path.abspath(xp3_path))
    if not os.path.isfile(xp3_path):
        result.protection = "error"
        result.error = f"XP3 file not found: {xp3_path}"
        return result

    try:
        with open(xp3_path, "rb") as fp:
            entries, custom_prot, custom_chunk = _read_xp3_index(fp)
            result.total_files = len(entries)
            result.encrypted_files = sum(1 for e in entries if e.is_protected)

            if custom_prot == "hxv4":
                result.protection = "hxv4"
                result.needs_exe_key_extraction = True
                result.notes.append(
                    "Archive uses KrkrZ Hxv4 encrypted index; requires PC-side key/decryption."
                )
                return result

            if custom_prot and custom_prot.startswith("custom:"):
                result.protection = custom_prot
                result.needs_exe_key_extraction = True
                result.notes.append(
                    f"Archive contains custom chunk '{custom_chunk}'; requires game-specific decryption."
                )
                return result

            if result.encrypted_files == 0:
                result.protection = "plain"
                result.decrypted_ok = True
                result.filter_name = "noop"
                result.suggested_filter = NoOpFilter()
                result.notes.append("Archive has no encrypted entries (0x80000000 not set).")
                return result

            samples = _select_probe_samples(entries, limit=5)
            if not samples:
                result.protection = "unknown_encrypted"
                result.needs_exe_key_extraction = True
                result.notes.append("Encrypted entries found, but no non-empty sample segments could be read.")
                return result

            # Preload sample payloads (full payload when <= 8 MiB for Adler32 verification)
            sample_payloads: List[Tuple[_Xp3Entry, bytes, bool]] = []
            for ent in samples:
                read_full = ent.orig_size <= 8 * 1024 * 1024
                raw = _read_entry_raw_payload(
                    fp, ent, max_bytes=None if read_full else 4096
                )
                sample_payloads.append((ent, raw, read_full))

            primary_entry, primary_raw, _primary_full = sample_payloads[0]
            result.sample_file = primary_entry.name

            # Build candidate filters to probe
            candidates: List[Xp3Filter] = [
                NoOpFilter(),
                Adler32XorFilter(shift=0),
                Adler32XorFilter(shift=8),
                Adler32XorFilter(shift=16),
                Adler32XorFilter(shift=24),
            ]
            if extra_filters:
                candidates.extend(extra_filters)

            # Deduce candidate constant single-byte XOR keys from known binary magics / UTF-16 BOM
            deduced_keys: set[int] = set()
            for ent, raw, _is_full in sample_payloads:
                if not raw:
                    continue
                ext = os.path.splitext(ent.name)[1].lower()
                expected_list = list(KNOWN_BINARY_MAGICS.get(ext, ()))
                if ext in TEXT_EXTENSIONS:
                    expected_list.append(b"\xff\xfe")
                for magic in expected_list:
                    if len(raw) >= len(magic):
                        k = raw[0] ^ magic[0]
                        if k != 0 and k not in deduced_keys:
                            if all((raw[i] ^ k) == magic[i] for i in range(len(magic))):
                                deduced_keys.add(k)
            for k in sorted(deduced_keys):
                candidates.append(SimpleXorFilter(k))

            # Evaluate each candidate across all samples
            for flt in candidates:
                magic_hits = 0
                adler_hits = 0
                adler_checks = 0
                all_ok = True

                for ent, raw, is_full in sample_payloads:
                    dec = flt.decrypt(raw, 0, ent.adler32, ent.name)
                    m_ok = _matches_expected_magic(ent.name, dec)
                    a_ok = False
                    if is_full and ent.adler32:
                        adler_checks += 1
                        a_ok = (zlib.adler32(dec) & 0xFFFFFFFF) == ent.adler32
                        if a_ok:
                            adler_hits += 1
                    if m_ok:
                        magic_hits += 1
                    # Require either magic or adler32 match; if adler32 was checked, require it to pass
                    if adler_checks > 0 and is_full and ent.adler32 and not a_ok:
                        all_ok = False
                        break
                    if not m_ok and not a_ok:
                        all_ok = False
                        break

                if all_ok and (magic_hits > 0 or adler_hits > 0):
                    result.decrypted_ok = True
                    result.filter_name = flt.name
                    result.suggested_filter = flt
                    result.needs_exe_key_extraction = False
                    result.sample_magic_ok = magic_hits > 0
                    result.sample_adler32_ok = adler_checks > 0 and adler_hits == adler_checks
                    result.verified_samples = len(sample_payloads)
                    if isinstance(flt, NoOpFilter):
                        result.protection = "protected_flag_only"
                        result.notes.append(
                            "Entries carry the 0x80000000 protected flag, but payloads are already plaintext "
                            "(NoOpFilter verified via magic + Adler-32). Clearing the flag produces a clean XP3."
                        )
                    else:
                        result.protection = "standard_xor"
                        result.notes.append(
                            f"Matched filter '{flt.name}' across {len(sample_payloads)} sample(s)."
                        )
                    return result

            # None of the standard filters matched
            result.protection = "unknown_encrypted"
            result.decrypted_ok = False
            result.needs_exe_key_extraction = True
            result.notes.append(
                f"Standard XOR filters did not match sample '{primary_entry.name}'. "
                "Game likely uses CX / custom key encryption in the Win32 executable."
            )
            return result
    except Exception as exc:
        result.protection = "error"
        result.error = str(exc)
        return result


# ---------------------------------------------------------------------------
# Streaming XP3 Decryption to Plain XP3
# ---------------------------------------------------------------------------

@dataclass
class Xp3DecryptResult:
    """Summary returned by ``decrypt_xp3_to_plain``."""

    src_xp3: str
    dst_xp3: str
    total_files: int
    decrypted_files: int
    output_size: int
    filter_name: str

    def to_dict(self) -> Dict[str, Any]:
        return {
            "src_xp3": self.src_xp3,
            "dst_xp3": self.dst_xp3,
            "total_files": self.total_files,
            "decrypted_files": self.decrypted_files,
            "output_size": self.output_size,
            "filter_name": self.filter_name,
        }


def _pack_file_chunk(
    name: str,
    info_flags: int,
    orig_size: int,
    comp_size: int,
    segments: List[_Xp3Segment],
    adler32: int,
    extra_chunks: List[Tuple[bytes, bytes]],
) -> bytes:
    name_u16 = name.encode("utf-16-le")
    name_chars = len(name_u16) // 2

    info_body = (
        struct.pack("<IQQH", info_flags, orig_size, comp_size, name_chars) + name_u16
    )
    info_chunk = b"info" + struct.pack("<Q", len(info_body)) + info_body

    segm_body = bytearray()
    for seg in segments:
        segm_body += struct.pack(
            "<IQQQ", seg.flags, seg.offset, seg.orig_size, seg.comp_size
        )
    segm_chunk = b"segm" + struct.pack("<Q", len(segm_body)) + bytes(segm_body)

    adlr_body = struct.pack("<I", adler32 & 0xFFFFFFFF)
    adlr_chunk = b"adlr" + struct.pack("<Q", len(adlr_body)) + adlr_body

    body = bytearray(info_chunk + segm_chunk + adlr_chunk)
    for tag, payload in extra_chunks:
        body += tag + struct.pack("<Q", len(payload)) + payload

    return b"File" + struct.pack("<Q", len(body)) + bytes(body)


def decrypt_xp3_to_plain(
    src_xp3: str,
    dst_xp3: str,
    decrypt_fn: DecryptFnLike = None,
    *,
    compress_segments: Optional[bool] = None,
    progress_cb: Optional[Callable[[int, int, str], None]] = None,
) -> Xp3DecryptResult:
    """Stream an encrypted XP3 into a clean unencrypted XP3 without modifying ``src_xp3``.

    Clears the ``0x80000000`` protected flag on every file entry, applies
    ``decrypt_fn`` to protected entries (tracking segment logical offsets),
    and writes a standard compressed XP3 index.

    Args:
        src_xp3: Path to source XP3 archive (opened read-only, never modified).
        dst_xp3: Path to output unencrypted XP3 archive (must differ from ``src_xp3``).
        decrypt_fn: ``Xp3Filter`` instance, callable ``(data, offset, adler32[, filename]) -> bytes``,
            or ``None`` (defaults to ``NoOpFilter``).
        compress_segments: If ``None`` (default), preserves each segment's original
            compression flag. Set ``True`` or ``False`` to force zlib compression on/off.
        progress_cb: Optional callback ``(index, total, filename)``.
    """
    src_abs = os.path.abspath(src_xp3)
    dst_abs = os.path.abspath(dst_xp3)
    if src_abs == dst_abs:
        raise ValueError("dst_xp3 must be a different path from src_xp3 (never modify source in place).")
    if not os.path.isfile(src_abs):
        raise FileNotFoundError(f"Source XP3 not found: {src_abs}")

    flt = _coerce_filter(decrypt_fn)
    os.makedirs(os.path.dirname(dst_abs) or ".", exist_ok=True)

    decrypted_count = 0
    raw_index = bytearray()

    with open(src_abs, "rb") as src, open(dst_abs, "wb") as dst:
        entries, custom_prot, _custom_chunk = _read_xp3_index(src)
        if custom_prot == "hxv4":
            raise ValueError("Cannot decrypt KrkrZ Hxv4 index with standard XP3 stream decryptor.")

        # Reserve 19-byte XP3 v1 header: 11-byte magic + 8-byte index offset placeholder
        dst.write(XP3_MAGIC)
        dst.write(struct.pack("<Q", 0))

        total = len(entries)
        for idx, entry in enumerate(entries):
            if progress_cb:
                progress_cb(idx, total, entry.name)

            new_segments: List[_Xp3Segment] = []
            logical_offset = 0
            total_orig = 0
            total_comp = 0
            running_adler = 1  # zlib.adler32 initial value

            is_noop = isinstance(flt, NoOpFilter)

            for seg in entry.segments:
                src.seek(seg.offset)
                was_compressed = bool(seg.flags & 1)
                want_compressed = was_compressed if compress_segments is None else compress_segments
                seg_dst_offset = dst.tell()

                # Fast path: no decryption needed and compression setting unchanged
                if (not entry.is_protected or is_noop) and (want_compressed == was_compressed):
                    raw_disk = src.read(seg.comp_size)
                    dst.write(raw_disk)
                    new_segments.append(
                        _Xp3Segment(
                            flags=seg.flags,
                            offset=seg_dst_offset,
                            orig_size=seg.orig_size,
                            comp_size=len(raw_disk),
                        )
                    )
                    logical_offset += seg.orig_size
                    total_orig += seg.orig_size
                    total_comp += len(raw_disk)
                    continue

                raw_disk = src.read(seg.comp_size)
                plain = zlib.decompress(raw_disk) if was_compressed else raw_disk

                if entry.is_protected:
                    plain = flt.decrypt(plain, logical_offset, entry.adler32, entry.name)

                running_adler = zlib.adler32(plain, running_adler) & 0xFFFFFFFF
                logical_offset += len(plain)

                if want_compressed:
                    stored = zlib.compress(plain, level=6)
                    new_seg_flags = seg.flags | 1
                else:
                    stored = plain
                    new_seg_flags = seg.flags & ~1

                dst.write(stored)
                new_segments.append(
                    _Xp3Segment(
                        flags=new_seg_flags,
                        offset=seg_dst_offset,
                        orig_size=len(plain),
                        comp_size=len(stored),
                    )
                )
                total_orig += len(plain)
                total_comp += len(stored)

            if entry.is_protected:
                decrypted_count += 1

            clean_flags = entry.info_flags & ~XP3_FILE_PROTECTED_FLAG
            final_adler = (
                entry.adler32
                if (not entry.is_protected or is_noop) and compress_segments is None
                else running_adler
            )

            raw_index += _pack_file_chunk(
                name=entry.name,
                info_flags=clean_flags,
                orig_size=total_orig,
                comp_size=total_comp,
                segments=new_segments,
                adler32=final_adler,
                extra_chunks=entry.extra_chunks,
            )

        index_offset = dst.tell()
        comp_index = zlib.compress(bytes(raw_index), level=6)
        dst.write(struct.pack("<BQQ", 1, len(comp_index), len(raw_index)))
        dst.write(comp_index)

        # Patch index offset in header
        dst.seek(len(XP3_MAGIC))
        dst.write(struct.pack("<Q", index_offset))

    output_size = os.path.getsize(dst_abs)
    return Xp3DecryptResult(
        src_xp3=src_abs,
        dst_xp3=dst_abs,
        total_files=len(entries),
        decrypted_files=decrypted_count,
        output_size=output_size,
        filter_name=flt.name,
    )
