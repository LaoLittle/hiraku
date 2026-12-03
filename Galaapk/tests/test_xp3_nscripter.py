"""Unit and live-asset tests for galaapk.xp3_decrypt and galaapk.nscripter_packer."""
from __future__ import annotations

import hashlib
import os
import struct
import tempfile
import unittest
import zlib
from typing import Dict, Optional, Tuple

from galaapk.detector import XP3_MAGIC, inspect_xp3
from galaapk.nscripter_packer import (
    NSCRIPT_XOR_KEY,
    decode_nscript_dat,
    export_onscripter_package,
    inspect_nsa_archive,
)
from galaapk.xp3_decrypt import (
    XP3_FILE_PROTECTED_FLAG,
    Adler32XorFilter,
    MasterKeyFilter,
    NoOpFilter,
    SimpleXorFilter,
    Xp3Filter,
    _read_entry_raw_payload,
    _read_xp3_index,
    decrypt_xp3_to_plain,
    probe_xp3_encryption,
)


KITAKU_DATA_XP3 = r"f:\gal\帰宅少女の誘い方\data.xp3"
NARCISSU_DIR = r"f:\gal\水仙"
NARCISSU_NSCRIPT = os.path.join(NARCISSU_DIR, "nscript.dat")
NARCISSU_NSA = os.path.join(NARCISSU_DIR, "arc.nsa")


def _build_synthetic_xp3(
    path: str,
    files: Dict[str, bytes],
    *,
    encrypt_filter: Optional[Xp3Filter] = None,
    mark_protected: bool = True,
    compress_segments: bool = True,
) -> None:
    """Create a valid KiriKiri2 XP3 archive for testing."""
    raw_index = bytearray()
    with open(path, "wb") as f:
        f.write(XP3_MAGIC)
        f.write(struct.pack("<Q", 0))

        for name, plain in files.items():
            adler = zlib.adler32(plain) & 0xFFFFFFFF
            payload = (
                encrypt_filter.decrypt(plain, 0, adler, name)
                if (encrypt_filter is not None and mark_protected)
                else plain
            )
            seg_offset = f.tell()
            if compress_segments:
                stored = zlib.compress(payload, level=6)
                seg_flags = 1
            else:
                stored = payload
                seg_flags = 0
            f.write(stored)

            name_u16 = name.encode("utf-16-le")
            info_flags = XP3_FILE_PROTECTED_FLAG if mark_protected else 0
            info_body = (
                struct.pack("<IQQH", info_flags, len(plain), len(stored), len(name_u16) // 2)
                + name_u16
            )
            info_chunk = b"info" + struct.pack("<Q", len(info_body)) + info_body

            segm_body = struct.pack("<IQQQ", seg_flags, seg_offset, len(plain), len(stored))
            segm_chunk = b"segm" + struct.pack("<Q", len(segm_body)) + segm_body

            adlr_body = struct.pack("<I", adler)
            adlr_chunk = b"adlr" + struct.pack("<Q", len(adlr_body)) + adlr_body

            file_body = info_chunk + segm_chunk + adlr_chunk
            raw_index += b"File" + struct.pack("<Q", len(file_body)) + file_body

        idx_off = f.tell()
        comp_idx = zlib.compress(bytes(raw_index), level=6)
        f.write(struct.pack("<BQQ", 1, len(comp_idx), len(raw_index)))
        f.write(comp_idx)
        f.seek(len(XP3_MAGIC))
        f.write(struct.pack("<Q", idx_off))


def _read_all_xp3_files(path: str) -> Dict[str, bytes]:
    with open(path, "rb") as f:
        entries, _, _ = _read_xp3_index(f)
        return {e.name: _read_entry_raw_payload(f, e) for e in entries}


def _build_synthetic_nsa(
    path: str,
    entries: list[Tuple[str, int, bytes, int]],
) -> None:
    """Create a synthetic .nsa archive: entries = [(name, comp_id, data, orig_size), ...]."""
    header_parts = bytearray()
    rel_off = 0
    for name, comp_id, data, orig_size in entries:
        header_parts += name.encode("cp932") + b"\x00"
        header_parts += struct.pack(">BIII", comp_id, rel_off, len(data), orig_size)
        rel_off += len(data)

    base_offset = 6 + len(header_parts)
    with open(path, "wb") as f:
        f.write(struct.pack(">HI", len(entries), base_offset))
        f.write(header_parts)
        for _name, _comp_id, data, _orig_size in entries:
            f.write(data)


def _sample_files() -> Dict[str, bytes]:
    return {
        "bgimage/test.bmp": b"BM" + struct.pack("<I", 64) + b"\x00" * 58,
        "fgimage/chara.png": b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR" + b"\x11" * 40,
        "bgm/theme.ogg": b"OggS\x00\x02" + b"\x00" * 20 + b"vorbis-test-data",
        "startup.tjs": "\ufeff// startup script\nSystem.inform('ok');\n".encode("utf-16-le"),
    }


class TestXp3Decrypt(unittest.TestCase):
    def test_noop_protected_flag_probe_and_decrypt(self) -> None:
        samples = _sample_files()
        with tempfile.TemporaryDirectory() as td:
            src = os.path.join(td, "enc.xp3")
            dst = os.path.join(td, "plain.xp3")
            _build_synthetic_xp3(src, samples, encrypt_filter=NoOpFilter(), mark_protected=True)
            with open(src, "rb") as f:
                src_hash_before = hashlib.sha256(f.read()).hexdigest()

            probe = probe_xp3_encryption(src)
            self.assertTrue(probe.decrypted_ok)
            self.assertEqual(probe.filter_name, "noop")
            self.assertEqual(probe.protection, "protected_flag_only")
            self.assertFalse(probe.needs_exe_key_extraction)
            self.assertTrue(probe.sample_magic_ok)
            self.assertTrue(probe.sample_adler32_ok)

            res = decrypt_xp3_to_plain(src, dst, probe.suggested_filter)
            self.assertEqual(res.total_files, len(samples))
            self.assertEqual(res.decrypted_files, len(samples))

            # Source must remain untouched
            with open(src, "rb") as f:
                src_hash_after = hashlib.sha256(f.read()).hexdigest()
            self.assertEqual(src_hash_before, src_hash_after)

            # Destination must report 0 encrypted files via detector.inspect_xp3
            info = inspect_xp3(dst)
            self.assertEqual(info.encrypted_files, 0)
            self.assertEqual(info.total_files, len(samples))
            self.assertEqual(info.protection, "plain")
            self.assertFalse(info.is_encrypted)
            self.assertEqual(_read_all_xp3_files(dst), samples)

    def test_simple_xor_probe_and_decrypt(self) -> None:
        samples = _sample_files()
        flt = SimpleXorFilter(0x5A)
        with tempfile.TemporaryDirectory() as td:
            src = os.path.join(td, "simple_xor.xp3")
            dst = os.path.join(td, "plain.xp3")
            _build_synthetic_xp3(src, samples, encrypt_filter=flt, mark_protected=True)

            self.assertEqual(inspect_xp3(src).encrypted_files, len(samples))

            probe = probe_xp3_encryption(src)
            self.assertTrue(probe.decrypted_ok)
            self.assertEqual(probe.filter_name, "simple_xor(0x5a)")
            self.assertEqual(probe.protection, "standard_xor")
            self.assertFalse(probe.needs_exe_key_extraction)

            decrypt_xp3_to_plain(src, dst, probe.suggested_filter)
            info = inspect_xp3(dst)
            self.assertEqual(info.encrypted_files, 0)
            self.assertFalse(info.is_encrypted)
            self.assertEqual(_read_all_xp3_files(dst), samples)

    def test_adler32_xor_probe_and_decrypt(self) -> None:
        samples = _sample_files()
        for shift in (0, 8, 16, 24):
            with self.subTest(shift=shift), tempfile.TemporaryDirectory() as td:
                flt = Adler32XorFilter(shift=shift)
                src = os.path.join(td, f"adler_{shift}.xp3")
                dst = os.path.join(td, f"plain_{shift}.xp3")
                _build_synthetic_xp3(src, samples, encrypt_filter=flt, mark_protected=True)

                probe = probe_xp3_encryption(src)
                self.assertTrue(probe.decrypted_ok)
                self.assertEqual(probe.filter_name, f"adler32_xor(shift={shift})")
                self.assertFalse(probe.needs_exe_key_extraction)

                decrypt_xp3_to_plain(src, dst, probe.suggested_filter)
                info = inspect_xp3(dst)
                self.assertEqual(info.encrypted_files, 0)
                self.assertEqual(_read_all_xp3_files(dst), samples)

    def test_master_key_and_callable_filter_decrypt(self) -> None:
        samples = _sample_files()
        mk_flt = MasterKeyFilter(master_key=0x12345678, secondary_key=0xAB)
        with tempfile.TemporaryDirectory() as td:
            src = os.path.join(td, "master.xp3")
            dst1 = os.path.join(td, "plain1.xp3")
            dst2 = os.path.join(td, "plain2.xp3")
            _build_synthetic_xp3(
                src, samples, encrypt_filter=mk_flt, mark_protected=True, compress_segments=False
            )

            # Without extra_filters, unknown custom scheme should flag needs_exe_key_extraction
            probe_unknown = probe_xp3_encryption(src)
            self.assertFalse(probe_unknown.decrypted_ok)
            self.assertTrue(probe_unknown.needs_exe_key_extraction)

            # With extra_filters, probe matches MasterKeyFilter
            probe_known = probe_xp3_encryption(src, extra_filters=[mk_flt])
            self.assertTrue(probe_known.decrypted_ok)
            self.assertFalse(probe_known.needs_exe_key_extraction)

            # Decrypt with MasterKeyFilter directly
            decrypt_xp3_to_plain(src, dst1, mk_flt)
            self.assertEqual(inspect_xp3(dst1).encrypted_files, 0)
            self.assertEqual(_read_all_xp3_files(dst1), samples)

            # Decrypt with plain Python callable
            def custom_fn(data: bytes, offset: int, adler32: int) -> bytes:
                return mk_flt.decrypt(data, offset, adler32)

            decrypt_xp3_to_plain(src, dst2, custom_fn)
            self.assertEqual(inspect_xp3(dst2).encrypted_files, 0)
            self.assertEqual(_read_all_xp3_files(dst2), samples)

    def test_refuses_in_place_overwrite(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            src = os.path.join(td, "same.xp3")
            _build_synthetic_xp3(src, _sample_files())
            with self.assertRaises(ValueError):
                decrypt_xp3_to_plain(src, src, NoOpFilter())

    @unittest.skipUnless(os.path.isfile(KITAKU_DATA_XP3), "Live kitaku data.xp3 not present")
    def test_live_probe_kitaku_data_xp3(self) -> None:
        probe = probe_xp3_encryption(KITAKU_DATA_XP3)
        self.assertEqual(probe.total_files, 1194)
        self.assertEqual(probe.encrypted_files, 1193)
        self.assertTrue(probe.decrypted_ok)
        self.assertEqual(probe.filter_name, "noop")
        self.assertEqual(probe.protection, "protected_flag_only")
        self.assertFalse(probe.needs_exe_key_extraction)
        self.assertTrue(probe.sample_magic_ok)
        self.assertTrue(probe.sample_adler32_ok)
        self.assertGreaterEqual(probe.verified_samples, 3)


class TestNscripterPacker(unittest.TestCase):
    def test_decode_nscript_auto_detect_gbk_and_sjis(self) -> None:
        gbk_script = (
            ';mode800\r\n*define\r\ncaption "水仙 简体中文版"\r\nnsa\r\ngame\r\n'
            '*start\r\n这是一段简体中文测试文本，用于验证自动编码检测。\r\n'
        )
        sjis_script = (
            ';mode640\r\n*define\r\ncaption "ナルキッソス 日本語版"\r\nnsa\r\ngame\r\n'
            '*start\r\nこれは日本語のテストスクリプトです。ひらがなとカタカナを確認します。\r\n'
        )
        xor_tbl = bytes(i ^ NSCRIPT_XOR_KEY for i in range(256))

        with tempfile.TemporaryDirectory() as td:
            p_gbk = os.path.join(td, "nscript_gbk.dat")
            p_sjis = os.path.join(td, "nscript_sjis.dat")
            with open(p_gbk, "wb") as f:
                f.write(gbk_script.encode("gbk").translate(xor_tbl))
            with open(p_sjis, "wb") as f:
                f.write(sjis_script.encode("cp932").translate(xor_tbl))

            r_gbk = decode_nscript_dat(p_gbk)
            self.assertEqual(r_gbk.encoding, "gbk")
            self.assertEqual(r_gbk.replacement_count, 0)
            self.assertEqual(r_gbk.resolution, (800, 600))
            self.assertEqual(r_gbk.caption, "水仙 简体中文版")
            self.assertTrue(r_gbk.uses_nsa)

            r_sjis = decode_nscript_dat(p_sjis)
            self.assertEqual(r_sjis.encoding, "cp932")
            self.assertEqual(r_sjis.replacement_count, 0)
            self.assertEqual(r_sjis.resolution, (640, 480))
            self.assertEqual(r_sjis.caption, "ナルキッソス 日本語版")
            self.assertTrue(r_sjis.uses_nsa)

    def test_inspect_synthetic_nsa(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            nsa_path = os.path.join(td, "arc.nsa")
            _build_synthetic_nsa(
                nsa_path,
                [
                    ("bgm\\01.mp3", 0, b"MP3DATA" * 10, 70),
                    ("cg\\title.bmp", 1, b"SPBDATA" * 5, 1024),
                    ("se\\click.wav", 2, b"LZSSDATA", 512),
                ],
            )
            info = inspect_nsa_archive(nsa_path)
            self.assertTrue(info.header_valid)
            self.assertEqual(info.entry_count, 3)
            self.assertEqual(info.compression_counts, {"none": 1, "SPB": 1, "LZSS": 1})
            self.assertEqual(info.entries[0].filename, "bgm\\01.mp3")
            self.assertEqual(info.entries[1].compression_type, "SPB")
            self.assertEqual(info.entries[2].compression_type, "LZSS")
            self.assertEqual(info.total_original_size, 70 + 1024 + 512)

    def test_export_synthetic_onscripter_package_lossless(self) -> None:
        xor_tbl = bytes(i ^ NSCRIPT_XOR_KEY for i in range(256))
        with tempfile.TemporaryDirectory() as td:
            src_dir = os.path.join(td, "MyOnsGame")
            out_dir = os.path.join(td, "MyOnsGame_android")
            os.makedirs(src_dir)

            # Game files
            script = ';mode800\r\n*define\r\ncaption "测试游戏"\r\nnsa\r\n'
            with open(os.path.join(src_dir, "nscript.dat"), "wb") as f:
                f.write(script.encode("gbk").translate(xor_tbl))
            _build_synthetic_nsa(
                os.path.join(src_dir, "arc.nsa"),
                [("bg\\01.jpg", 0, b"\xff\xd8\xff\xe0" + b"A" * 100, 104)],
            )
            with open(os.path.join(src_dir, "nar01.mpg"), "wb") as f:
                f.write(b"\x00\x00\x01\xba" + b"V" * 256)

            # Files that MUST be excluded
            with open(os.path.join(src_dir, "backup.7z"), "wb") as f:
                f.write(b"7z\xbc\xaf\x27\x1c" + b"X" * 32)
            with open(os.path.join(src_dir, "archive.rar"), "wb") as f:
                f.write(b"Rar!" + b"Y" * 32)
            with open(os.path.join(src_dir, "nana25w.exe"), "wb") as f:
                f.write(b"MZ" + b"E" * 64)
            with open(os.path.join(src_dir, "oggdec.dll"), "wb") as f:
                f.write(b"MZ" + b"D" * 64)

            # Provide a dummy font file to test font bundling deterministically
            dummy_font = os.path.join(td, "fake_cjk.ttf")
            with open(dummy_font, "wb") as f:
                f.write(b"\x00\x01\x00\x00" + b"F" * 128)

            res = export_onscripter_package(
                src_dir, out_dir, font_path=dummy_font, verify_full_hash=True
            )
            self.assertTrue(res.verified)
            self.assertEqual(res.verification_errors, [])
            self.assertIn("backup.7z", res.excluded_backups)
            self.assertIn("archive.rar", res.excluded_backups)
            self.assertIn("nana25w.exe", res.excluded_win_binaries)
            self.assertIn("oggdec.dll", res.excluded_win_binaries)

            # Preserved files exist and match source
            for fn in ("arc.nsa", "nscript.dat", "nar01.mpg", "default.ttf", "ons.cfg", "README_ONS.txt"):
                self.assertTrue(os.path.isfile(os.path.join(out_dir, fn)), f"Missing {fn}")

            # Excluded files must NOT exist in output
            for fn in ("backup.7z", "archive.rar", "nana25w.exe", "oggdec.dll"):
                self.assertFalse(os.path.exists(os.path.join(out_dir, fn)), f"Should exclude {fn}")

            with open(res.ons_cfg_path, "r", encoding="utf-8") as f:
                cfg_text = f.read()
            self.assertIn("encoding=gbk", cfg_text)
            self.assertIn("resolution=800x600", cfg_text)
            self.assertIn("font=default.ttf", cfg_text)

            with open(res.readme_path, "r", encoding="utf-8") as f:
                readme_text = f.read()
            self.assertIn("Verification Status: PASSED", readme_text)
            self.assertIn("arc.nsa", readme_text)
            self.assertIn("nscript.dat", readme_text)

    @unittest.skipUnless(os.path.isfile(NARCISSU_NSCRIPT), "Live 水仙 nscript.dat not present")
    def test_live_decode_narcissu_nscript(self) -> None:
        res = decode_nscript_dat(NARCISSU_NSCRIPT)
        self.assertEqual(res.encoding, "gbk")
        self.assertEqual(res.resolution, (800, 600))
        self.assertTrue(res.uses_nsa)
        self.assertIsNotNone(res.caption)
        self.assertIn("简体中文版", res.caption or "")
        self.assertIn("*define", res.text[:200])

    @unittest.skipUnless(os.path.isfile(NARCISSU_NSA), "Live 水仙 arc.nsa not present")
    def test_live_inspect_narcissu_nsa(self) -> None:
        info = inspect_nsa_archive(NARCISSU_NSA)
        self.assertTrue(info.header_valid)
        self.assertEqual(info.entry_count, 3061)
        self.assertEqual(info.base_offset, 97425)
        self.assertEqual(info.compression_counts.get("none"), 2951)
        self.assertEqual(info.compression_counts.get("SPB"), 110)
        self.assertEqual(len(info.entries), 3061)
        self.assertEqual(info.entries[0].filename, "bgm\\3_1.mp3")

    @unittest.skipUnless(os.path.isdir(NARCISSU_DIR), "Live 水仙 directory not present")
    def test_live_export_narcissu_package(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_dir = os.path.join(td, "narcissu_ons")
            res = export_onscripter_package(NARCISSU_DIR, out_dir)
            self.assertTrue(res.verified, f"Verification errors: {res.verification_errors}")
            self.assertIn("水仙.7z", res.excluded_backups)
            self.assertIn("nana25w.exe", res.excluded_win_binaries)
            self.assertIn("oggdec.dll", res.excluded_win_binaries)
            for fn in ("arc.nsa", "nscript.dat", "nar01.mpg", "default.ttf", "ons.cfg", "README_ONS.txt"):
                self.assertTrue(os.path.isfile(os.path.join(out_dir, fn)), f"Missing {fn}")
            self.assertFalse(os.path.exists(os.path.join(out_dir, "水仙.7z")))
            self.assertFalse(os.path.exists(os.path.join(out_dir, "nana25w.exe")))
            self.assertFalse(os.path.exists(os.path.join(out_dir, "oggdec.dll")))
            self.assertIsNotNone(res.nscript_info)
            self.assertEqual(res.nscript_info.encoding, "gbk")
            self.assertEqual(len(res.nsa_archives), 1)
            self.assertEqual(res.nsa_archives[0].entry_count, 3061)


if __name__ == "__main__":
    unittest.main()
