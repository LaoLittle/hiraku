"""Binary AndroidManifest.xml (AXML) and resources.arsc (ARSC) patcher.

Modifies string pool entries (e.g. package name and app_name) cleanly without
requiring aapt2/apktool or Java.
"""
from __future__ import annotations

import struct
from typing import Dict, List, Optional, Tuple


RES_STRING_POOL_TYPE = 0x0001
RES_TABLE_TYPE = 0x0002
RES_XML_TYPE = 0x0003
RES_XML_START_NAMESPACE_TYPE = 0x0100
RES_XML_END_NAMESPACE_TYPE = 0x0101
RES_XML_START_ELEMENT_TYPE = 0x0102
RES_XML_END_ELEMENT_TYPE = 0x0103
RES_XML_CDATA_TYPE = 0x0104
RES_XML_RESOURCE_MAP_TYPE = 0x0180
RES_TABLE_PACKAGE_TYPE = 0x0200

SORTED_FLAG = 0x00000001
UTF8_FLAG = 0x00000100

TYPE_STRING = 0x03
TYPE_INT_DEC = 0x10

ANDROID_NS_URI = "http://schemas.android.com/apk/res/android"
ATTR_RES_NAME = 0x01010003
ATTR_RES_SCREEN_ORIENTATION = 0x0101001E
ATTR_RES_VALUE = 0x01010024


def _read_utf8_len(buf: bytes, pos: int) -> Tuple[int, int]:
    b = buf[pos]
    if b & 0x80:
        val = ((b & 0x7F) << 8) | buf[pos + 1]
        return val, pos + 2
    return b, pos + 1


def _encode_utf8_len(val: int) -> bytes:
    if val >= 0x80:
        return bytes([(val >> 8) | 0x80, val & 0xFF])
    return bytes([val])


def _read_utf16_len(buf: bytes, pos: int) -> Tuple[int, int]:
    u = struct.unpack_from("<H", buf, pos)[0]
    if u & 0x8000:
        u2 = struct.unpack_from("<H", buf, pos + 2)[0]
        return ((u & 0x7FFF) << 16) | u2, pos + 4
    return u, pos + 2


def _encode_utf16_len(val: int) -> bytes:
    if val >= 0x8000:
        hi = ((val >> 16) & 0x7FFF) | 0x8000
        lo = val & 0xFFFF
        return struct.pack("<HH", hi, lo)
    return struct.pack("<H", val)


def _parse_string_pool(chunk: bytes) -> Tuple[List[str], int, int]:
    """Parse a RES_STRING_POOL_TYPE chunk into (strings, flags, header_size)."""
    ctype, hsz, _csz = struct.unpack_from("<HHI", chunk, 0)
    if ctype != RES_STRING_POOL_TYPE:
        raise ValueError(f"Expected RES_STRING_POOL_TYPE (0x0001), got 0x{ctype:04x}")
    scount, stcount, flags, str_start, _sty_start = struct.unpack_from("<IIIII", chunk, 8)
    if stcount != 0:
        raise NotImplementedError("Styled string pools are not supported by this patcher")

    is_utf8 = bool(flags & UTF8_FLAG)
    offsets = list(struct.unpack_from(f"<{scount}I", chunk, hsz))

    strings: List[str] = []
    for off in offsets:
        p = str_start + off
        if is_utf8:
            _char_len, p = _read_utf8_len(chunk, p)
            byte_len, p = _read_utf8_len(chunk, p)
            s = chunk[p : p + byte_len].decode("utf-8", errors="surrogatepass")
        else:
            char_len, p = _read_utf16_len(chunk, p)
            s = chunk[p : p + char_len * 2].decode("utf-16le", errors="surrogatepass")
        strings.append(s)
    return strings, flags, hsz


def _build_string_pool(strings: List[str], flags: int, hsz: int = 28) -> bytes:
    """Serialize a list of strings into a RES_STRING_POOL_TYPE chunk."""
    is_utf8 = bool(flags & UTF8_FLAG)
    new_offsets: List[int] = []
    blob = bytearray()
    for s in strings:
        new_offsets.append(len(blob))
        if is_utf8:
            encoded = s.encode("utf-8", errors="surrogatepass")
            # UTF-16 code unit count for char_len
            utf16_units = len(s.encode("utf-16le", errors="surrogatepass")) // 2
            blob += _encode_utf8_len(utf16_units)
            blob += _encode_utf8_len(len(encoded))
            blob += encoded
            blob += b"\x00"
        else:
            encoded = s.encode("utf-16le", errors="surrogatepass")
            utf16_units = len(encoded) // 2
            blob += _encode_utf16_len(utf16_units)
            blob += encoded
            blob += b"\x00\x00"

    while len(blob) % 4 != 0:
        blob += b"\x00"

    scount = len(strings)
    new_str_start = hsz + scount * 4
    new_csz = new_str_start + len(blob)

    out = bytearray()
    out += struct.pack("<HHI", RES_STRING_POOL_TYPE, hsz, new_csz)
    out += struct.pack("<IIIII", scount, 0, flags, new_str_start, 0)
    out += struct.pack(f"<{scount}I", *new_offsets)
    out += blob
    return bytes(out)


def _patch_string_pool(chunk: bytes, replacements: Dict[str, str]) -> bytes:
    strings, flags, hsz = _parse_string_pool(chunk)
    patched = [replacements.get(s, s) for s in strings]
    return _build_string_pool(patched, flags, hsz)


def _remap_idx(idx: int, index_map: List[int]) -> int:
    if idx < 0:
        return idx
    return index_map[idx]


def _remap_xml_chunk(chunk: bytes, index_map: List[int]) -> bytes:
    """Remap all string pool indices inside an AXML node chunk."""
    ctype, hsz, csz = struct.unpack_from("<HHI", chunk, 0)
    buf = bytearray(chunk)

    if ctype in (
        RES_XML_START_NAMESPACE_TYPE,
        RES_XML_END_NAMESPACE_TYPE,
        RES_XML_START_ELEMENT_TYPE,
        RES_XML_END_ELEMENT_TYPE,
        RES_XML_CDATA_TYPE,
    ):
        line, comment = struct.unpack_from("<Ii", buf, 8)
        struct.pack_into("<Ii", buf, 8, line, _remap_idx(comment, index_map))

    if ctype in (RES_XML_START_NAMESPACE_TYPE, RES_XML_END_NAMESPACE_TYPE):
        prefix, uri = struct.unpack_from("<ii", buf, hsz)
        struct.pack_into(
            "<ii", buf, hsz, _remap_idx(prefix, index_map), _remap_idx(uri, index_map)
        )
    elif ctype == RES_XML_END_ELEMENT_TYPE:
        ns, name = struct.unpack_from("<ii", buf, hsz)
        struct.pack_into(
            "<ii", buf, hsz, _remap_idx(ns, index_map), _remap_idx(name, index_map)
        )
    elif ctype == RES_XML_CDATA_TYPE:
        data, tv_sz, tv_r0, tv_type, tv_data = struct.unpack_from("<iHBBI", buf, hsz)
        data = _remap_idx(data, index_map)
        if tv_type == TYPE_STRING:
            tv_data = _remap_idx(tv_data, index_map)
        struct.pack_into("<iHBBI", buf, hsz, data, tv_sz, tv_r0, tv_type, tv_data)
    elif ctype == RES_XML_START_ELEMENT_TYPE:
        ns, name, astart, asize, acount, id_i, cls_i, sty_i = struct.unpack_from(
            "<iiHHHHHH", buf, hsz
        )
        struct.pack_into(
            "<ii", buf, hsz, _remap_idx(ns, index_map), _remap_idx(name, index_map)
        )
        for i in range(acount):
            ap = hsz + astart + i * asize
            a_ns, a_name, a_raw, tv_sz, tv_r0, tv_type, tv_data = struct.unpack_from(
                "<iiiHBBI", buf, ap
            )
            a_ns = _remap_idx(a_ns, index_map)
            a_name = _remap_idx(a_name, index_map)
            a_raw = _remap_idx(a_raw, index_map)
            if tv_type == TYPE_STRING:
                tv_data = _remap_idx(tv_data, index_map)
            struct.pack_into(
                "<iiiHBBI", buf, ap, a_ns, a_name, a_raw, tv_sz, tv_r0, tv_type, tv_data
            )

    return bytes(buf)


def _set_element_int_attr(
    chunk: bytes,
    ns_idx: int,
    attr_name_idx: int,
    int_val: int,
    res_ids: List[int],
) -> bytes:
    """Add or update an integer attribute on a START_ELEMENT chunk, keeping attrs sorted by res ID."""
    ctype, hsz, _csz = struct.unpack_from("<HHI", chunk, 0)
    line, comment = struct.unpack_from("<Ii", chunk, 8)
    ns, name, astart, asize, acount, id_i, cls_i, sty_i = struct.unpack_from(
        "<iiHHHHHH", chunk, hsz
    )

    attrs: List[Tuple[int, int, int, int, int, int, int, int]] = []
    found = False
    for i in range(acount):
        ap = hsz + astart + i * asize
        a_ns, a_name, a_raw, tv_sz, tv_r0, tv_type, tv_data = struct.unpack_from(
            "<iiiHBBI", chunk, ap
        )
        if a_ns == ns_idx and a_name == attr_name_idx:
            attrs.append((a_ns, a_name, -1, 8, 0, TYPE_INT_DEC, int_val & 0xFFFFFFFF, i + 1))
            found = True
        else:
            attrs.append((a_ns, a_name, a_raw, tv_sz, tv_r0, tv_type, tv_data, i + 1))

    if not found:
        attrs.append((ns_idx, attr_name_idx, -1, 8, 0, TYPE_INT_DEC, int_val & 0xFFFFFFFF, 0))

    # AOSP TypedArray.obtainAttributes() requires resource-ID attributes sorted ascending
    attrs.sort(
        key=lambda a: (
            res_ids[a[1]] if 0 <= a[1] < len(res_ids) else 0xFFFFFFFF,
            a[1],
        )
    )

    old_to_new_pos = {a[7]: idx + 1 for idx, a in enumerate(attrs) if a[7] != 0}
    new_id_i = old_to_new_pos.get(id_i, 0) if id_i else 0
    new_cls_i = old_to_new_pos.get(cls_i, 0) if cls_i else 0
    new_sty_i = old_to_new_pos.get(sty_i, 0) if sty_i else 0

    new_acount = len(attrs)
    new_csz = hsz + astart + new_acount * 20
    out = bytearray()
    out += struct.pack("<HHIIi", ctype, hsz, new_csz, line, comment)
    out += struct.pack(
        "<iiHHHHHH", ns, name, astart, 20, new_acount, new_id_i, new_cls_i, new_sty_i
    )
    for a_ns, a_name, a_raw, tv_sz, tv_r0, tv_type, tv_data, _old_pos in attrs:
        out += struct.pack("<iiiHBBI", a_ns, a_name, a_raw, tv_sz, tv_r0, tv_type, tv_data)
    return bytes(out)


def _make_meta_data_chunks(
    tag_idx: int,
    android_ns_idx: int,
    name_attr_idx: int,
    value_attr_idx: int,
    key_str_idx: int,
    val_str_idx: int,
) -> Tuple[bytes, bytes]:
    """Build START_ELEMENT and END_ELEMENT chunks for <meta-data android:name=... android:value=.../>."""
    # android:name (0x01010003) < android:value (0x01010024) -> sorted by resource ID
    start = bytearray()
    start += struct.pack("<HHIIi", RES_XML_START_ELEMENT_TYPE, 16, 16 + 20 + 40, 0, -1)
    start += struct.pack("<iiHHHHHH", -1, tag_idx, 20, 20, 2, 0, 0, 0)
    start += struct.pack(
        "<iiiHBBI", android_ns_idx, name_attr_idx, key_str_idx, 8, 0, TYPE_STRING, key_str_idx
    )
    start += struct.pack(
        "<iiiHBBI", android_ns_idx, value_attr_idx, val_str_idx, 8, 0, TYPE_STRING, val_str_idx
    )
    end = struct.pack("<HHIIiii", RES_XML_END_ELEMENT_TYPE, 16, 24, 0, -1, -1, tag_idx)
    return bytes(start), end


def patch_manifest(
    manifest_bytes: bytes,
    old_package: str,
    new_package: str,
    meta_data: Optional[Dict[str, str]] = None,
    screen_orientation: Optional[int] = None,
    activity_replacement: Optional[Tuple[str, str]] = None,
    extra_strings: Optional[Dict[str, str]] = None,
) -> bytes:
    """Patch binary AndroidManifest.xml: replace package, optionally inject <meta-data> and set screenOrientation."""
    ctype, hsz, _csz = struct.unpack_from("<HHI", manifest_bytes, 0)
    if ctype != RES_XML_TYPE:
        raise ValueError(f"Expected RES_XML_TYPE, got 0x{ctype:04x}")

    sp_type, _sp_hsz, sp_csz = struct.unpack_from("<HHI", manifest_bytes, hsz)
    if sp_type != RES_STRING_POOL_TYPE:
        raise ValueError("Expected StringPool immediately after XML header")

    old_sp = manifest_bytes[hsz : hsz + sp_csz]
    rest = manifest_bytes[hsz + sp_csz :]

    replacements = {old_package: new_package}
    replacements.update(extra_strings or {})
    if activity_replacement:
        replacements[activity_replacement[0]] = activity_replacement[1]
    # Fast path when only replacing string values
    if not meta_data and screen_orientation is None:
        new_sp = _patch_string_pool(old_sp, replacements)
        new_total = hsz + len(new_sp) + len(rest)
        return struct.pack("<HHI", ctype, hsz, new_total) + new_sp + rest

    strings, sp_flags, sp_hsz = _parse_string_pool(old_sp)
    strings = [replacements.get(s, s) for s in strings]

    # Parse remaining chunks: optional ResourceMap (0x0180) + XML node chunks
    pos = 0
    res_ids: List[int] = []
    has_res_map = False
    if pos + 8 <= len(rest):
        rm_type, rm_hsz, rm_csz = struct.unpack_from("<HHI", rest, pos)
        if rm_type == RES_XML_RESOURCE_MAP_TYPE:
            has_res_map = True
            rcount = (rm_csz - rm_hsz) // 4
            res_ids = list(struct.unpack_from(f"<{rcount}I", rest, pos + rm_hsz))
            pos += rm_csz

    xml_chunks: List[bytes] = []
    while pos < len(rest):
        _ct, _ch, c_sz = struct.unpack_from("<HHI", rest, pos)
        xml_chunks.append(rest[pos : pos + c_sz])
        pos += c_sz

    # Collect required resource-mapped attribute names
    needed_res_attrs: List[Tuple[int, str]] = []
    if screen_orientation is not None:
        needed_res_attrs.append((ATTR_RES_SCREEN_ORIENTATION, "screenOrientation"))
    if meta_data:
        needed_res_attrs.append((ATTR_RES_NAME, "name"))
        needed_res_attrs.append((ATTR_RES_VALUE, "value"))

    old_m = len(res_ids)
    res_entries: List[Tuple[int, str, Optional[int]]] = [
        (res_ids[i], strings[i], i) for i in range(old_m)
    ]
    existing_rids = set(res_ids)
    for rid, attr_name in needed_res_attrs:
        if rid not in existing_rids:
            res_entries.append((rid, attr_name, None))
            existing_rids.add(rid)
    res_entries.sort(key=lambda e: e[0])

    new_strings: List[str] = []
    new_res_ids: List[int] = []
    old_to_new: List[int] = [-1] * len(strings)

    for rid, s, old_idx in res_entries:
        new_idx = len(new_strings)
        new_strings.append(s)
        new_res_ids.append(rid)
        if old_idx is not None:
            old_to_new[old_idx] = new_idx

    for old_idx in range(old_m, len(strings)):
        old_to_new[old_idx] = len(new_strings)
        new_strings.append(strings[old_idx])

    def ensure_plain_string(val: str) -> int:
        # Search non-resource region first so we don't alias an attribute name index
        for idx in range(len(new_res_ids), len(new_strings)):
            if new_strings[idx] == val:
                return idx
        idx = len(new_strings)
        new_strings.append(val)
        return idx

    android_ns_idx = ensure_plain_string(ANDROID_NS_URI)
    app_tag_idx = ensure_plain_string("application")
    activity_tag_idx = ensure_plain_string("activity")

    rid_to_idx = {rid: idx for idx, rid in enumerate(new_res_ids)}

    meta_tag_idx = ensure_plain_string("meta-data") if meta_data else -1
    meta_pairs: List[Tuple[int, int]] = []
    if meta_data:
        for k, v in meta_data.items():
            meta_pairs.append((ensure_plain_string(k), ensure_plain_string(v)))

    # Remap all existing XML chunks to new string pool indices
    remapped = [_remap_xml_chunk(ch, old_to_new) for ch in xml_chunks]

    # Apply structural edits: activity screenOrientation and <application> <meta-data>
    final_chunks: List[bytes] = []
    for ch in remapped:
        ct, ch_hsz, _ch_csz = struct.unpack_from("<HHI", ch, 0)
        if (
            screen_orientation is not None
            and ct == RES_XML_START_ELEMENT_TYPE
        ):
            el_ns, el_name = struct.unpack_from("<ii", ch, ch_hsz)
            if el_ns == -1 and el_name == activity_tag_idx:
                ch = _set_element_int_attr(
                    ch,
                    android_ns_idx,
                    rid_to_idx[ATTR_RES_SCREEN_ORIENTATION],
                    screen_orientation,
                    new_res_ids,
                )
        elif meta_pairs and ct == RES_XML_END_ELEMENT_TYPE:
            el_ns, el_name = struct.unpack_from("<ii", ch, ch_hsz)
            if el_ns == -1 and el_name == app_tag_idx:
                for k_idx, v_idx in meta_pairs:
                    m_start, m_end = _make_meta_data_chunks(
                        meta_tag_idx,
                        android_ns_idx,
                        rid_to_idx[ATTR_RES_NAME],
                        rid_to_idx[ATTR_RES_VALUE],
                        k_idx,
                        v_idx,
                    )
                    final_chunks.append(m_start)
                    final_chunks.append(m_end)
        final_chunks.append(ch)

    new_sp = _build_string_pool(new_strings, sp_flags & ~SORTED_FLAG, sp_hsz)
    body = bytearray(new_sp)
    if has_res_map or new_res_ids:
        rm_csz = 8 + 4 * len(new_res_ids)
        body += struct.pack("<HHI", RES_XML_RESOURCE_MAP_TYPE, 8, rm_csz)
        body += struct.pack(f"<{len(new_res_ids)}I", *new_res_ids)
    for ch in final_chunks:
        body += ch

    new_total = hsz + len(body)
    return struct.pack("<HHI", ctype, hsz, new_total) + bytes(body)


def patch_arsc(
    arsc_bytes: bytes,
    old_app_name: str,
    new_app_name: str,
    new_package: str | None = None,
) -> bytes:
    """Replace app_name (and optionally package name) in resources.arsc."""
    ctype, hsz, csz = struct.unpack_from("<HHI", arsc_bytes, 0)
    if ctype != RES_TABLE_TYPE:
        raise ValueError(f"Expected RES_TABLE_TYPE, got 0x{ctype:04x}")
    pkg_count = struct.unpack_from("<I", arsc_bytes, 8)[0]

    sp_type, _sp_hsz, sp_csz = struct.unpack_from("<HHI", arsc_bytes, hsz)
    if sp_type != RES_STRING_POOL_TYPE:
        raise ValueError("Expected global StringPool in resources.arsc")

    old_sp = arsc_bytes[hsz : hsz + sp_csz]
    rest = bytearray(arsc_bytes[hsz + sp_csz :])
    new_sp = _patch_string_pool(old_sp, {old_app_name: new_app_name})

    # Optionally update the fixed 256-byte UTF-16LE package name in RES_TABLE_PACKAGE_TYPE
    if new_package is not None and len(rest) >= 268:
        p_type, _p_hsz, _p_csz = struct.unpack_from("<HHI", rest, 0)
        if p_type == RES_TABLE_PACKAGE_TYPE:
            encoded_pkg = new_package.encode("utf-16le")[:254]
            padded = encoded_pkg + b"\x00" * (256 - len(encoded_pkg))
            rest[12 : 12 + 256] = padded

    new_total = hsz + len(new_sp) + len(rest)
    header = struct.pack("<HHII", ctype, hsz, new_total, pkg_count)
    return header + new_sp + bytes(rest)
