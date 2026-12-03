"""Pure-Python DEX patcher for krkrsdl2 classes.dex.

Patches ``Lorg/libsdl/app/SDLActivity;->getMainSharedObject()Ljava/lang/String;``
so that right before ``SDLActivity.nativeRunMain()`` starts ``libmain.so``, it calls:

    SDLActivity.nativeSetenv(
        "KRKRSDL2_PATH",
        SDLActivity.getContext().getApplicationInfo().nativeLibraryDir,
    );

This works across all Android versions (including Android 11-16 with randomized
``/data/app/~~.../<pkg>-.../lib/arm64`` paths) without requiring a JDK, smali,
or Android NDK, and without shifting any DEX string/type/field/method indices or
section offsets (100% ART ``dex_file_verifier`` compliant).
"""
from __future__ import annotations

import hashlib
import struct
import zlib

NO_INDEX = 0xFFFFFFFF


def _read_uleb128(data: bytes | bytearray, pos: int) -> tuple[int, int]:
    result = 0
    shift = 0
    while True:
        b = data[pos]
        pos += 1
        result |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            break
        shift += 7
    return result, pos


def _encode_uleb128(value: int) -> bytes:
    out = bytearray()
    while True:
        b = value & 0x7F
        value >>= 7
        if value:
            b |= 0x80
        out.append(b)
        if not value:
            break
    return bytes(out)


def _parse_string_table(dex: bytes) -> tuple[int, list[int], list[str]]:
    string_ids_size, string_ids_off = struct.unpack_from("<II", dex, 56)
    offsets: list[int] = []
    strings: list[str] = []
    for i in range(string_ids_size):
        off = struct.unpack_from("<I", dex, string_ids_off + i * 4)[0]
        offsets.append(off)
        _, p = _read_uleb128(dex, off)
        end = dex.index(b"\x00", p)
        strings.append(dex[p:end].decode("utf-8", errors="replace"))
    return string_ids_off, offsets, strings


def _parse_type_table(dex: bytes, strings: list[str]) -> list[str]:
    type_ids_size, type_ids_off = struct.unpack_from("<II", dex, 64)
    return [
        strings[struct.unpack_from("<I", dex, type_ids_off + i * 4)[0]]
        for i in range(type_ids_size)
    ]


def _parse_proto_table(dex: bytes, strings: list[str], types: list[str]) -> list[str]:
    proto_ids_size, proto_ids_off = struct.unpack_from("<II", dex, 72)
    protos: list[str] = []
    for i in range(proto_ids_size):
        _, ret_idx, params_off = struct.unpack_from("<III", dex, proto_ids_off + i * 12)
        params = ""
        if params_off != 0:
            plen = struct.unpack_from("<I", dex, params_off)[0]
            p_types = [
                types[struct.unpack_from("<H", dex, params_off + 4 + j * 2)[0]]
                for j in range(plen)
            ]
            params = "".join(p_types)
        protos.append(f"({params}){types[ret_idx]}")
    return protos


def _find_field_idx(
    dex: bytes, strings: list[str], types: list[str], class_desc: str, field_name: str
) -> int:
    field_ids_size, field_ids_off = struct.unpack_from("<II", dex, 80)
    for i in range(field_ids_size):
        cls_idx, _, name_idx = struct.unpack_from("<HHI", dex, field_ids_off + i * 8)
        if types[cls_idx] == class_desc and strings[name_idx] == field_name:
            return i
    raise ValueError(f"Field not found in DEX: {class_desc}->{field_name}")


def _find_method_idx(
    dex: bytes,
    strings: list[str],
    types: list[str],
    protos: list[str],
    class_desc: str,
    method_name: str,
    proto_sig: str,
) -> int:
    method_ids_size, method_ids_off = struct.unpack_from("<II", dex, 88)
    for i in range(method_ids_size):
        cls_idx, proto_idx, name_idx = struct.unpack_from("<HHI", dex, method_ids_off + i * 8)
        if (
            types[cls_idx] == class_desc
            and strings[name_idx] == method_name
            and protos[proto_idx] == proto_sig
        ):
            return i
    raise ValueError(f"Method not found in DEX: {class_desc}->{method_name}{proto_sig}")


def _find_class_def(dex: bytes, types: list[str], class_desc: str) -> tuple[int, int, int]:
    class_defs_size, class_defs_off = struct.unpack_from("<II", dex, 96)
    for i in range(class_defs_size):
        off = class_defs_off + i * 32
        cls_idx, _, _, _, src_file_idx, _, class_data_off, _ = struct.unpack_from(
            "<IIIIIIII", dex, off
        )
        if types[cls_idx] == class_desc:
            return off, src_file_idx, class_data_off
    raise ValueError(f"Class not found in DEX: {class_desc}")


def _find_method_code_off(dex: bytes, class_data_off: int, target_method_idx: int) -> int:
    pos = class_data_off
    static_fields_size, pos = _read_uleb128(dex, pos)
    instance_fields_size, pos = _read_uleb128(dex, pos)
    direct_methods_size, pos = _read_uleb128(dex, pos)
    virtual_methods_size, pos = _read_uleb128(dex, pos)

    for _ in range(static_fields_size + instance_fields_size):
        _, pos = _read_uleb128(dex, pos)  # field_idx_diff
        _, pos = _read_uleb128(dex, pos)  # access_flags

    for count in (direct_methods_size, virtual_methods_size):
        mid = 0
        for _ in range(count):
            diff, pos = _read_uleb128(dex, pos)
            mid += diff
            _, pos = _read_uleb128(dex, pos)  # access_flags
            code_off, pos = _read_uleb128(dex, pos)
            if mid == target_method_idx:
                return code_off
    raise ValueError(f"Method idx {target_method_idx} not found in class_data at 0x{class_data_off:x}")


def _find_string_data_section_end(dex: bytes) -> int:
    map_off = struct.unpack_from("<I", dex, 52)[0]
    map_count = struct.unpack_from("<I", dex, map_off)[0]
    items = []
    for i in range(map_count):
        mtype, _, msize, moff = struct.unpack_from("<HHII", dex, map_off + 4 + i * 12)
        items.append((moff, mtype, msize))
    items.sort()
    for idx, (moff, mtype, _) in enumerate(items):
        if mtype == 0x2002:  # TYPE_STRING_DATA_ITEM
            if idx + 1 < len(items):
                return items[idx + 1][0]
            return len(dex)
    raise ValueError("TYPE_STRING_DATA_ITEM not found in DEX map_list")


def _enc_35c(opcode: int, regs: list[int], method_idx: int) -> list[int]:
    a = len(regs)
    padded = (regs + [0, 0, 0, 0, 0])[:5]
    c, d, e, f, g = padded
    w0 = (a << 12) | (g << 8) | opcode
    w1 = method_idx & 0xFFFF
    w2 = (f << 12) | (e << 8) | (d << 4) | c
    return [w0, w1, w2]


def _enc_21c(opcode: int, reg: int, idx: int) -> list[int]:
    return [(reg << 8) | opcode, idx & 0xFFFF]


def _enc_22c(opcode: int, reg_a: int, reg_b: int, idx: int) -> list[int]:
    return [(reg_b << 12) | (reg_a << 8) | opcode, idx & 0xFFFF]


def _enc_11x(opcode: int, reg: int) -> list[int]:
    return [(reg << 8) | opcode]


def patch_dex_set_krkrsdl2_path(
    dex_bytes: bytes,
    env_name: str = "KRKRSDL2_PATH",
) -> bytes:
    """Patch krkrsdl2 ``classes.dex`` to export ``KRKRSDL2_PATH=nativeLibraryDir``.

    Replaces the unused debug source-file string ``KirikiriSDL2Activity.java``
    in-place inside ``TYPE_STRING_DATA_ITEM`` (preserving UTF-16 sort order and
    all DEX indices/section offsets), clears ``KirikiriSDL2Activity.source_file_idx``,
    and updates ``SDLActivity.getMainSharedObject()`` in-place to call
    ``SDLActivity.nativeSetenv(env_name, nativeLibraryDir)`` before returning
    ``nativeLibraryDir + "/libmain.so"``.
    """
    if not dex_bytes.startswith(b"dex\n03"):
        raise ValueError("Input is not a valid DEX file")

    buf = bytearray(dex_bytes)
    string_ids_off, str_offs, strings = _parse_string_table(dex_bytes)
    types = _parse_type_table(dex_bytes, strings)
    protos = _parse_proto_table(dex_bytes, strings, types)

    # 1. Reuse the debug-only "KirikiriSDL2Activity.java" string slot for env_name
    target_slot_str = "KirikiriSDL2Activity.java"
    if env_name in strings:
        env_str_idx = strings.index(env_name)
    else:
        if target_slot_str not in strings:
            raise ValueError(
                f"Expected debug string {target_slot_str!r} not found in classes.dex"
            )
        env_str_idx = strings.index(target_slot_str)
        # Verify strict UTF-16 sort order is preserved
        if env_str_idx > 0 and not (strings[env_str_idx - 1] < env_name):
            raise ValueError(
                f"{env_name!r} would violate DEX string_ids sort order against {strings[env_str_idx - 1]!r}"
            )
        if env_str_idx + 1 < len(strings) and not (env_name < strings[env_str_idx + 1]):
            raise ValueError(
                f"{env_name!r} would violate DEX string_ids sort order against {strings[env_str_idx + 1]!r}"
            )
        if not all(str_offs[i] < str_offs[i + 1] for i in range(len(str_offs) - 1)):
            raise ValueError("DEX string_data_item offsets are not monotonically ordered")

        old_start = str_offs[env_str_idx]
        old_end = str_offs[env_str_idx + 1] if env_str_idx + 1 < len(str_offs) else _find_string_data_section_end(dex_bytes)
        old_len = old_end - old_start
        new_entry = _encode_uleb128(len(env_name)) + env_name.encode("utf-8") + b"\x00"
        if len(new_entry) > old_len:
            raise ValueError(
                f"Replacement string {env_name!r} ({len(new_entry)}B) exceeds slot size ({old_len}B)"
            )

        delta = old_len - len(new_entry)
        section_end = _find_string_data_section_end(dex_bytes)
        tail = bytes(buf[old_end:section_end])
        buf[old_start : old_start + len(new_entry)] = new_entry
        buf[old_start + len(new_entry) : section_end - delta] = tail
        if delta > 0:
            buf[section_end - delta : section_end] = b"\x00" * delta
            for i in range(env_str_idx + 1, len(str_offs)):
                struct.pack_into("<I", buf, string_ids_off + i * 4, str_offs[i] - delta)

        # Clear KirikiriSDL2Activity's source_file_idx so nothing references the old debug name
        krkr_cls_off, _, _ = _find_class_def(
            dex_bytes, types, "Lpw/uyjulian/krkrsdl2/KirikiriSDL2Activity;"
        )
        struct.pack_into("<I", buf, krkr_cls_off + 16, NO_INDEX)

    # 2. Resolve all existing DEX IDs needed by getMainSharedObject()
    str_slash = strings.index("/")
    str_libmain = strings.index("libmain.so")
    type_sb = types.index("Ljava/lang/StringBuilder;")
    fld_native_lib_dir = _find_field_idx(
        dex_bytes, strings, types, "Landroid/content/pm/ApplicationInfo;", "nativeLibraryDir"
    )
    m_get_context = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Lorg/libsdl/app/SDLActivity;", "getContext", "()Landroid/content/Context;"
    )
    m_get_app_info = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Landroid/content/Context;", "getApplicationInfo", "()Landroid/content/pm/ApplicationInfo;"
    )
    m_native_setenv = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Lorg/libsdl/app/SDLActivity;", "nativeSetenv", "(Ljava/lang/String;Ljava/lang/String;)V"
    )
    m_sb_init = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Ljava/lang/StringBuilder;", "<init>", "()V"
    )
    m_sb_append = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Ljava/lang/StringBuilder;", "append", "(Ljava/lang/String;)Ljava/lang/StringBuilder;"
    )
    m_sb_to_string = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Ljava/lang/StringBuilder;", "toString", "()Ljava/lang/String;"
    )
    m_get_main_so = _find_method_idx(
        dex_bytes, strings, types, protos,
        "Lorg/libsdl/app/SDLActivity;", "getMainSharedObject", "()Ljava/lang/String;"
    )

    _, _, sdl_class_data_off = _find_class_def(
        dex_bytes, types, "Lorg/libsdl/app/SDLActivity;"
    )
    code_off = _find_method_code_off(dex_bytes, sdl_class_data_off, m_get_main_so)

    regs_size, ins_size, outs_size, tries_size, _debug_off, insns_size = struct.unpack_from(
        "<HHHHII", buf, code_off
    )
    if regs_size < 4 or outs_size < 2 or tries_size != 0:
        raise ValueError(
            f"Unexpected getMainSharedObject code_item: regs={regs_size}, outs={outs_size}, tries={tries_size}"
        )

    # 3. Assemble patched Dalvik bytecode (uses v0, v1, v2; preserves p0 in v3)
    code_units: list[int] = []
    # v2 = SDLActivity.getContext().getApplicationInfo().nativeLibraryDir
    code_units += _enc_35c(0x71, [], m_get_context)             # invoke-static {}, getContext()
    code_units += _enc_11x(0x0C, 2)                             # move-result-object v2
    code_units += _enc_35c(0x6E, [2], m_get_app_info)           # invoke-virtual {v2}, getApplicationInfo()
    code_units += _enc_11x(0x0C, 2)                             # move-result-object v2
    code_units += _enc_22c(0x54, 2, 2, fld_native_lib_dir)      # iget-object v2, v2, nativeLibraryDir
    # SDLActivity.nativeSetenv("KRKRSDL2_PATH", v2)
    code_units += _enc_21c(0x1A, 1, env_str_idx)                # const-string v1, "KRKRSDL2_PATH"
    code_units += _enc_35c(0x71, [1, 2], m_native_setenv)       # invoke-static {v1, v2}, nativeSetenv
    # return new StringBuilder().append(v2).append("/").append("libmain.so").toString()
    code_units += _enc_21c(0x22, 1, type_sb)                    # new-instance v1, StringBuilder
    code_units += _enc_35c(0x70, [1], m_sb_init)                # invoke-direct {v1}, StringBuilder.<init>()
    code_units += _enc_35c(0x6E, [1, 2], m_sb_append)           # invoke-virtual {v1, v2}, append(String)
    code_units += _enc_21c(0x1A, 2, str_slash)                  # const-string v2, "/"
    code_units += _enc_35c(0x6E, [1, 2], m_sb_append)           # invoke-virtual {v1, v2}, append(String)
    code_units += _enc_21c(0x1A, 0, str_libmain)                # const-string v0, "libmain.so"
    code_units += _enc_35c(0x6E, [1, 0], m_sb_append)           # invoke-virtual {v1, v0}, append(String)
    code_units += _enc_35c(0x6E, [1], m_sb_to_string)           # invoke-virtual {v1}, toString()
    code_units += _enc_11x(0x0C, 0)                             # move-result-object v0
    code_units += _enc_11x(0x11, 0)                             # return-object v0

    if len(code_units) > insns_size:
        raise ValueError(
            f"Patched bytecode ({len(code_units)} cu) exceeds original insns_size ({insns_size} cu)"
        )
    # Pad remainder with nop (0x0000) so insns_size and all subsequent code_item offsets stay unchanged
    code_units += [0x0000] * (insns_size - len(code_units))

    # Clear debug_info_off on this code_item so stale line-number opcodes are not attached
    struct.pack_into("<I", buf, code_off + 8, 0)
    insns_off = code_off + 16
    struct.pack_into(f"<{insns_size}H", buf, insns_off, *code_units)

    # 4. Recompute DEX SHA-1 signature (bytes [32:]) and Adler-32 checksum (bytes [12:])
    buf[12:32] = hashlib.sha1(buf[32:]).digest()
    checksum = zlib.adler32(buf[12:]) & 0xFFFFFFFF
    struct.pack_into("<I", buf, 8, checksum)
    return bytes(buf)
