"""Non-destructive XP3 streaming patcher.

Appends virtual compatibility files (e.g. Override.tjs) into an XP3 stream
while copying into an APK, leaving the original game data.xp3 untouched on disk.
"""
from __future__ import annotations

import os
import struct
import zlib
from typing import BinaryIO, Dict, Tuple


XP3_MAGIC = b"XP3\r\n \n\x1a\x8b\x67\x01"
_NARROW_SCRIPT_EXTS = (".tjs", ".ks", ".asd", ".txt", ".csv", ".ini", ".func", ".ma")


def _needs_utf16_normalization(raw: bytes) -> bool:
    """Return True if text bytes are non-UTF8/non-UTF16 narrow script (e.g. Shift-JIS/GBK)."""
    if not raw:
        return False
    if raw.startswith((b"\xff\xfe", b"\xfe\xff", b"\xef\xbb\xbf")):
        return False
    try:
        raw.decode("utf-8")
        return False
    except UnicodeDecodeError:
        return True


def _normalize_narrow_scripts_in_index(
    f: BinaryIO,
    index: bytes,
    skip_names: set[str],
) -> Tuple[bytearray, Dict[str, bytes]]:
    """Strip narrow-encoded (Shift-JIS/GBK) script entries from index and return UTF-16LE replacements."""
    from .encoding_tools import detect_bytes_encoding

    kept = bytearray()
    replacements: Dict[str, bytes] = {}
    offset = 0
    while offset + 12 <= len(index):
        tag, length = struct.unpack_from("<4sQ", index, offset)
        end = offset + 12 + length
        if end > len(index):
            raise ValueError("Truncated XP3 index chunk")
        body = index[offset + 12 : end]
        replaced = False
        if tag == b"File":
            fname = None
            enc_flag = 0
            segs = []
            sub_off = 0
            while sub_off + 12 <= len(body):
                sub_tag, sub_len = struct.unpack_from("<4sQ", body, sub_off)
                sstart = sub_off + 12
                sdata = body[sstart : sstart + sub_len]
                sub_off = sstart + sub_len
                if sub_tag == b"info" and len(sdata) >= 22:
                    enc_flag = struct.unpack_from("<I", sdata, 0)[0]
                    nlen = struct.unpack_from("<H", sdata, 20)[0]
                    fname = sdata[22 : 22 + nlen * 2].decode("utf-16le", errors="replace")
                elif sub_tag == b"segm":
                    for i in range(0, len(sdata), 28):
                        if i + 28 <= len(sdata):
                            segs.append(struct.unpack_from("<IQQQ", sdata, i))
            if (
                fname
                and not (enc_flag & 0x80000000)
                and fname.casefold() not in skip_names
                and fname.lower().endswith(_NARROW_SCRIPT_EXTS)
                and segs
            ):
                try:
                    raw = bytearray()
                    for sf, soff, sorig, scomp in segs:
                        f.seek(soff)
                        b = f.read(scomp if (sf & 1) else sorig)
                        if sf & 1:
                            b = zlib.decompress(b)
                        raw += b
                    raw_bytes = bytes(raw)
                    if _needs_utf16_normalization(raw_bytes):
                        enc_name, _bom, _conf = detect_bytes_encoding(raw_bytes)
                        codec = enc_name if enc_name not in ("unknown", "binary", "utf-8", "ascii") else "cp932"
                        text = raw_bytes.decode(codec, errors="replace")
                        replacements[fname] = b"\xff\xfe" + text.encode("utf-16le")
                        replaced = True
                except Exception:
                    replaced = False
        if not replaced:
            kept += index[offset:end]
        offset = end
    return kept, replacements


def _make_xp3_file_entry(name: str, data_offset: int, data: bytes) -> bytes:
    """Build a standard uncompressed XP3 'File' index chunk."""
    name_u16 = name.encode("utf-16le")
    name_chars = len(name_u16) // 2

    # info chunk: flags(4) + orig_size(8) + comp_size(8) + name_len(2) + name_utf16le
    info_body = struct.pack("<IQQH", 0, len(data), len(data), name_chars) + name_u16
    info_chunk = b"info" + struct.pack("<Q", len(info_body)) + info_body

    # segm chunk: flags(4) + offset(8) + orig_size(8) + comp_size(8)
    segm_body = struct.pack("<IQQQ", 0, data_offset, len(data), len(data))
    segm_chunk = b"segm" + struct.pack("<Q", len(segm_body)) + segm_body

    # adlr chunk: adler32(4)
    adlr_body = struct.pack("<I", zlib.adler32(data) & 0xFFFFFFFF)
    adlr_chunk = b"adlr" + struct.pack("<Q", len(adlr_body)) + adlr_body

    file_body = info_chunk + segm_chunk + adlr_chunk
    return b"File" + struct.pack("<Q", len(file_body)) + file_body


def _rename_index_entries(index: bytes, renames: Dict[str, str]) -> bytes:
    rewritten = bytearray()
    used = set()
    offset = 0
    while offset + 12 <= len(index):
        tag, length = struct.unpack_from("<4sQ", index, offset)
        end = offset + 12 + length
        if end > len(index):
            raise ValueError("Truncated XP3 index chunk")
        body = index[offset + 12:end]
        if tag == b"File":
            sub_offset = 0
            while sub_offset + 12 <= len(body):
                sub_tag, sub_length = struct.unpack_from("<4sQ", body, sub_offset)
                start = sub_offset + 12
                if sub_tag == b"info" and sub_length >= 22:
                    count = struct.unpack_from("<H", body, start + 20)[0]
                    name_start = start + 22
                    name_end = name_start + count * 2
                    name = body[name_start:name_end].decode("utf-16le").casefold()
                    if name in used or name in renames.values():
                        raise ValueError(f"Conflicting XP3 script name: {name}")
                    if name in renames:
                        encoded = renames[name].encode("utf-16le")
                        body = (
                            body[:sub_offset] + struct.pack("<4sQ", sub_tag, sub_length + len(encoded) - count * 2)
                            + body[start:start + 20] + struct.pack("<H", len(encoded) // 2)
                            + encoded + body[name_end:]
                        )
                        used.add(name)
                    break
                sub_offset = start + sub_length
        rewritten += struct.pack("<4sQ", tag, len(body)) + body
        offset = end
    if offset != len(index) or used != set(renames):
        raise ValueError("Unable to locate the original script in the XP3 index")
    return rewritten


def prepare_xp3_patch(
    src_xp3_path: str,
    extra_files: Dict[str, bytes],
    *,
    rename_entries: Dict[str, str] | None = None,
    normalize_narrow_scripts: bool = False,
) -> Tuple[int, int, int, bytes, bytes]:
    """Read XP3 index and prepare new header + appended payload + new index.

    Returns:
        (total_output_size, copy_end_offset, index_ptr_offset, appended_blob, new_index_block)
    """
    with open(src_xp3_path, "rb") as f:
        magic = f.read(11)
        if magic != XP3_MAGIC:
            raise ValueError(f"Unsupported XP3 magic in {src_xp3_path}")

        idx_off = struct.unpack("<Q", f.read(8))[0]
        f.seek(idx_off)
        flags = struct.unpack("<B", f.read(1))[0]

        if flags == 0x80:
            # XP3 v2 extended header at idx_off: [0x80][size:8][real_idx_off:8]
            index_ptr_offset = idx_off + 1 + 8
            _sz = struct.unpack("<Q", f.read(8))[0]
            real_idx_off = struct.unpack("<Q", f.read(8))[0]
            f.seek(real_idx_off)
            flags = struct.unpack("<B", f.read(1))[0]
            copy_end = real_idx_off
        else:
            # XP3 v1 header: index pointer is at byte offset 11
            index_ptr_offset = 11
            copy_end = idx_off

        if flags & 1:
            csz, _usz = struct.unpack("<QQ", f.read(16))
            raw_index = bytearray(zlib.decompress(f.read(csz)))
        else:
            usz = struct.unpack("<Q", f.read(8))[0]
            raw_index = bytearray(f.read(usz))

        if rename_entries:
            raw_index = _rename_index_entries(raw_index, rename_entries)

        merged_extra: Dict[str, bytes] = dict(extra_files)
        if normalize_narrow_scripts:
            skip = {k.casefold() for k in merged_extra}
            raw_index, normalized = _normalize_narrow_scripts_in_index(f, bytes(raw_index), skip)
            if normalized:
                print(f"[xp3] Normalized {len(normalized)} narrow-encoded (Shift-JIS/GBK) scripts to UTF-16LE")
                merged_extra.update(normalized)

    # Append extra files right at copy_end
    appended = bytearray()
    cur_off = copy_end
    for fname, fdata in merged_extra.items():
        raw_index += _make_xp3_file_entry(fname, cur_off, fdata)
        appended += fdata
        cur_off += len(fdata)

    new_idx_off = cur_off
    comp_index = zlib.compress(bytes(raw_index), level=6)
    new_index_block = (
        struct.pack("<BQQ", 1, len(comp_index), len(raw_index)) + comp_index
    )
    total_size = copy_end + len(appended) + len(new_index_block)
    return total_size, copy_end, index_ptr_offset, bytes(appended), new_index_block


def stream_patched_xp3(
    src_xp3_path: str,
    dst: BinaryIO,
    extra_files: Dict[str, bytes],
    *,
    rename_entries: Dict[str, str] | None = None,
    prepared: Tuple[int, int, int, bytes, bytes] | None = None,
) -> None:
    """Stream patched XP3 directly to dst without modifying src_xp3_path."""
    _, copy_end, index_ptr_offset, appended, new_index_block = prepared or prepare_xp3_patch(
        src_xp3_path, extra_files, rename_entries=rename_entries,
    )
    new_idx_off = copy_end + len(appended)
    new_ptr_bytes = struct.pack("<Q", new_idx_off)

    with open(src_xp3_path, "rb") as src:
        pos = 0
        chunk_size = 4 * 1024 * 1024
        while pos < copy_end:
            to_read = min(chunk_size, copy_end - pos)
            buf = src.read(to_read)
            if not buf:
                break
            # Patch the 8-byte index offset pointer as it streams past
            buf_end = pos + len(buf)
            if pos <= index_ptr_offset < buf_end:
                ba = bytearray(buf)
                rel = index_ptr_offset - pos
                # In case the 8-byte pointer straddles a chunk boundary, handle cleanly
                if rel + 8 <= len(ba):
                    ba[rel : rel + 8] = new_ptr_bytes
                    buf = bytes(ba)
                else:
                    raise RuntimeError("Index pointer straddled chunk boundary")
            dst.write(buf)
            pos = buf_end

    dst.write(appended)
    dst.write(new_index_block)


def pack_directory_to_xp3(src_dir: str, dst_xp3_path: str) -> int:
    """Pack all files under src_dir into a clean, uncompressed-entry XP3 archive."""
    src_root = os.path.abspath(src_dir)
    os.makedirs(os.path.dirname(os.path.abspath(dst_xp3_path)), exist_ok=True)
    header_magic = b"XP3\r\n \n\x1a\x8b\x67\x01"
    index_entries: List[bytes] = []
    file_count = 0

    with open(dst_xp3_path, "wb") as out:
        out.write(header_magic)
        index_ptr_pos = out.tell()
        out.write(struct.pack("<Q", 0))  # placeholder for index offset

        for root, _dirs, files in os.walk(src_root):
            for fname in sorted(files):
                full_path = os.path.join(root, fname)
                rel = os.path.relpath(full_path, src_root).replace("\\", "/")
                if rel.lower().endswith(".xp3") or rel.lower() in ("asset_report.json", "ir_report.json"):
                    continue
                with open(full_path, "rb") as f:
                    data = f.read()
                data_offset = out.tell()
                out.write(data)
                index_entries.append(_make_xp3_file_entry(rel, data_offset, data))
                file_count += 1

        index_offset = out.tell()
        raw_index = b"".join(index_entries)
        compressed_index = zlib.compress(raw_index, level=6)
        out.write(b"\x01" + struct.pack("<QQ", len(compressed_index), len(raw_index)) + compressed_index)
        out.seek(index_ptr_pos)
        out.write(struct.pack("<Q", index_offset))

    return file_count
