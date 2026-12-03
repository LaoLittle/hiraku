"""Decode an NScripter SPB color stream into a 24-bit BMP."""
from __future__ import annotations

import struct


def decode_spb(payload: bytes, expected_size: int) -> bytes:
    if len(payload) < 7:
        raise ValueError("Truncated SPB header or color stream")
    width, height = struct.unpack_from(">HH", payload)
    pixels_per_plane = width * height
    stride = (width * 3 + 3) & ~3
    image_size = stride * height
    if not pixels_per_plane or pixels_per_plane > len(payload) * 4 or expected_size not in (image_size + 54, image_size + 56):
        raise ValueError("SPB dimensions disagree with the archive index")

    offset = 32

    def bits(count: int) -> int:
        nonlocal offset
        end = offset + count
        if end > len(payload) * 8:
            raise ValueError("Truncated SPB bit stream")
        i, shift = divmod(offset, 8)
        word = (payload[i] << 8) + (payload[i + 1] if i + 1 < len(payload) else 0)
        offset = end
        return (word >> (16 - shift - count)) & ((1 << count) - 1)

    bitmap = bytearray(image_size + 54)
    struct.pack_into("<2sI4xI", bitmap, 0, b"BM", len(bitmap), 54)
    struct.pack_into("<IiiHHII", bitmap, 14, 40, width, height, 1, 24, 0, image_size)

    for channel in range(3):
        value = bits(8)
        plane = bytearray([value])
        while len(plane) < pixels_per_plane:
            mode = bits(3)
            if mode == 0:
                plane.extend(bytes([value]) * 4)
                continue
            depth = bits(1) + 1 if mode == 7 else mode + 2
            for _ in range(4):
                code = bits(depth)
                if depth == 8:
                    value = code
                else:
                    delta = (code + 1) // 2 if code % 2 else -(code // 2)
                    value = (value + delta) % 256
                plane.append(value)

        for row in range(height):
            samples = plane[row * width:(row + 1) * width]
            if row % 2:
                samples.reverse()
            start = 54 + (height - row - 1) * stride + channel
            bitmap[start:start + width * 3:3] = samples
    return bytes(bitmap)
