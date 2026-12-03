"""Generate the small Android activity that initializes app-scoped external storage."""
from __future__ import annotations

import hashlib
import struct
import zlib
from collections import defaultdict

from .dex_patcher import _enc_35c, _encode_uleb128


BASE_ACTIVITY = "pw.uyjulian.krkrsdl2.KirikiriSDL2Activity"
EXTERNAL_ACTIVITY = "com.galaapk.runtime.ExternalDataActivity"
EXTERNAL_MANIFEST = "assets/galaapk_external.json"


def make_external_activity_dex() -> bytes:
    """Compile an Activity subclass with a constructor and a three-call onCreate.

    Android creates the external files directory when the owning app calls
    Context.getExternalFilesDir(null). The host can then push the game archives
    without granting the app general filesystem access.
    """
    def descriptor(name: str) -> str:
        return "L" + name.replace(".", "/") + ";"

    base, activity = map(descriptor, (BASE_ACTIVITY, EXTERNAL_ACTIVITY))
    bundle, string, file = map(descriptor, ("android.os.Bundle", "java.lang.String", "java.io.File"))
    context = descriptor("android.content.Context")
    types = sorted({base, activity, bundle, string, file, context, "V"})
    constructor = ("V", ())
    on_create = ("V", (bundle,))
    external_dir = (file, (string,))
    protos = sorted((constructor, on_create, external_dir))
    methods = sorted((
        (base, "<init>", constructor), (activity, "<init>", constructor),
        (base, "onCreate", on_create), (activity, "onCreate", on_create),
        (context, "getExternalFilesDir", external_dir),
    ))
    strings = sorted(set(types) | {"V", "VL", "LL"} | {m[1] for m in methods})
    string_id = {value: i for i, value in enumerate(strings)}
    type_id = {value: i for i, value in enumerate(types)}
    method_id = {value: i for i, value in enumerate(methods)}

    tables = [(1, len(strings), 4), (2, len(types), 4), (3, len(protos), 12),
              (5, len(methods), 8), (6, 1, 32)]
    offsets = {}
    cursor = 112
    for kind, count, width in tables:
        offsets[kind] = cursor
        cursor += count * width
    data_start = cursor
    dex = bytearray(cursor)
    map_items = [(0, 1, 0), *((kind, count, offsets[kind]) for kind, count, _ in tables)]
    data_items = defaultdict(list)

    def append(kind: int, body: bytes, alignment: int = 1) -> int:
        dex.extend(b"\0" * (-len(dex) % alignment))
        offset = len(dex)
        dex.extend(body)
        data_items[kind].append(offset)
        return offset

    for i, value in enumerate(strings):
        offset = append(0x2002, _encode_uleb128(len(value)) + value.encode("ascii") + b"\0")
        struct.pack_into("<I", dex, offsets[1] + 4 * i, offset)
    for i, value in enumerate(types):
        struct.pack_into("<I", dex, offsets[2] + 4 * i, string_id[value])
    for i, (result, params) in enumerate(protos):
        shorty = result[0] + "".join(p[0] for p in params)
        params_off = append(0x1001, struct.pack("<IH", 1, type_id[params[0]]), 4) if params else 0
        struct.pack_into("<III", dex, offsets[3] + 12 * i, string_id[shorty], type_id[result], params_off)
    for i, (owner, name, proto) in enumerate(methods):
        struct.pack_into("<HHI", dex, offsets[5] + 8 * i, type_id[owner], protos.index(proto), string_id[name])

    def code(registers: int, incoming: int, outgoing: int, insns: list[int]) -> int:
        return append(0x2001, struct.pack("<4HII", registers, incoming, outgoing, 0, 0, len(insns))
                      + struct.pack(f"<{len(insns)}H", *insns), 4)

    init_body = code(1, 1, 1, [
        *_enc_35c(0x70, [0], method_id[base, "<init>", constructor]), 0x000E,
    ])
    create_body = code(3, 2, 2, [
        0x0012,  # const/4 v0, 0 (null)
        *_enc_35c(0x6E, [1, 0], method_id[context, "getExternalFilesDir", external_dir]),
        *_enc_35c(0x6F, [1, 2], method_id[base, "onCreate", on_create]),
        0x000E,
    ])
    class_data = append(0x2000, b"".join(map(_encode_uleb128, (
        0, 0, 1, 1,
        method_id[activity, "<init>", constructor], 0x10001, init_body,
        method_id[activity, "onCreate", on_create], 0x0004, create_body,
    ))))
    struct.pack_into("<8I", dex, offsets[6], type_id[activity], 1, type_id[base], 0,
                     0xFFFFFFFF, 0, class_data, 0)

    for kind, places in data_items.items():
        map_items.append((kind, len(places), places[0]))
    map_offset = (len(dex) + 3) & ~3
    map_items.append((0x1000, 1, map_offset))
    map_items.sort(key=lambda entry: entry[2])
    append(0x1000, struct.pack("<I", len(map_items)) + b"".join(
        struct.pack("<HHII", kind, 0, count, offset) for kind, count, offset in map_items
    ), 4)

    dex[:8] = b"dex\n035\0"
    struct.pack_into("<20I", dex, 32, len(dex), 112, 0x12345678, 0, 0, map_offset,
                     len(strings), offsets[1], len(types), offsets[2], len(protos), offsets[3],
                     0, 0, len(methods), offsets[5], 1, offsets[6], len(dex) - data_start, data_start)
    dex[12:32] = hashlib.sha1(dex[32:]).digest()
    struct.pack_into("<I", dex, 8, zlib.adler32(dex[12:]))
    return bytes(dex)
