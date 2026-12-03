"""Unit tests for galaapk backend core modules:
- errors.py
- crash_server.py
- device_probe.py
- encoding_tools.py
- krkr_exporter.py
"""
from __future__ import annotations

import json
import os
import struct
import subprocess
import tempfile
import unittest
import urllib.request
import zlib
from unittest import mock

from galaapk.crash_server import CrashReportServer
from galaapk.detector import GameInfo, Xp3Info
from galaapk.device_probe import (
    DeviceInfo,
    compute_recommended_profile,
    list_devices,
    parse_adb_devices_output,
    parse_meminfo_total_mb,
    parse_probe_shell_output,
    parse_wm_size,
    probe_device,
)
from galaapk.encoding_tools import (
    convert_text_bytes,
    convert_text_file_lossless,
    detect_bytes_encoding,
    is_protected_binary,
    scan_directory_encodings,
    scan_xp3_encodings,
)
from galaapk.errors import (
    PorterError,
    build_diagnostic_report,
    save_diagnostic_report,
    upload_error_report,
    wrap_exception,
)
from galaapk.krkr_exporter import (
    KrkrExportOptions,
    export_krkr_package,
    generate_galaapk_config_tjs,
    verify_krkr_export,
)
from galaapk.xp3_patcher import XP3_MAGIC, _make_xp3_file_entry


def _build_test_xp3(path: str, files: dict[str, bytes]) -> None:
    """Create a minimal valid unencrypted XP3 v1 archive for testing."""
    data_start = 19  # 11-byte magic + 8-byte index offset
    payload = bytearray()
    index_raw = bytearray()
    cur_off = data_start
    for name, content in files.items():
        index_raw += _make_xp3_file_entry(name, cur_off, content)
        payload += content
        cur_off += len(content)

    comp_idx = zlib.compress(bytes(index_raw), level=6)
    idx_block = struct.pack("<BQQ", 1, len(comp_idx), len(index_raw)) + comp_idx

    with open(path, "wb") as f:
        f.write(XP3_MAGIC)
        f.write(struct.pack("<Q", cur_off))
        f.write(payload)
        f.write(idx_block)


class TestErrorsAndCrashServer(unittest.TestCase):
    def test_porter_error_and_wrap(self) -> None:
        err = PorterError(
            "E2001",
            reason="data.xp3 has 42 encrypted entries",
            details={"archive": "data.xp3"},
        )
        d = err.to_dict()
        self.assertEqual(d["code"], "E2001")
        self.assertEqual(d["severity"], "error")
        self.assertEqual(d["notes"], [])
        self.assertIn("Encrypted", d["title"])
        self.assertEqual(d["details"]["archive"], "data.xp3")
        self.assertIn("E2001", err.format_display())

        warn = PorterError(
            "E4005",
            reason="Game size is 3.35 GiB",
            severity="warning",
            notes=["Use KRKR Package Export for Tyranor/Kirikiroid2.", "Exclude .rar backups."],
        )
        wd = warn.to_dict()
        self.assertEqual(wd["severity"], "warning")
        self.assertEqual(len(wd["notes"]), 2)
        self.assertIn("[warning]", warn.format_display())
        self.assertIn("Exclude .rar backups.", warn.format_display())

        wrapped = wrap_exception(FileNotFoundError("Game directory not found: X:\\nope"))
        self.assertIsInstance(wrapped, PorterError)
        self.assertEqual(wrapped.code, "E1001")

    def test_diagnostic_report_and_server_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with CrashReportServer(host="127.0.0.1", port=0, storage_dir=tmp) as srv:
                self.assertTrue(srv.is_running)
                self.assertGreater(srv.actual_port, 0)

                # 1. GET /health
                with urllib.request.urlopen(f"{srv.base_url}/health", timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    health = json.loads(resp.read().decode("utf-8"))
                    self.assertEqual(health["status"], "ok")

                # 2. Build diagnostic report from an exception
                try:
                    raise PorterError("E4003", reason="Simulated disk full")
                except PorterError as exc:
                    game = GameInfo(
                        root_dir=tmp,
                        name="TestGame",
                        engine="KiriKiri",
                        total_size=123456,
                        xp3_files=[Xp3Info(path="data.xp3", filename="data.xp3", size=1000)],
                    )
                    dev = DeviceInfo(
                        serial="192.168.1.10:5555",
                        model="Pixel 9",
                        android_release="16",
                        sdk_int=36,
                        abilist=["arm64-v8a"],
                    )
                    report = build_diagnostic_report(
                        error=exc,
                        game_info=game,
                        device_info=dev,
                        log_lines=["line 1", "line 2", "error happened"],
                    )

                self.assertEqual(report["error"]["code"], "E4003")
                self.assertIn("Simulated disk full", report["stack_trace"])
                self.assertEqual(report["game_info"]["name"], "TestGame")
                self.assertEqual(report["device_info"]["sdk_int"], 36)
                self.assertEqual(len(report["log_tail"]), 3)

                # Save locally
                local_json = save_diagnostic_report(
                    report, os.path.join(tmp, "local_report.json")
                )
                self.assertTrue(os.path.isfile(local_json))

                # 3. POST /api/report via upload_error_report
                res = upload_error_report(srv.base_url, report, timeout=5.0)
                self.assertTrue(res["ok"], msg=res)
                self.assertEqual(res["status_code"], 200)
                report_id = res["report_id"]
                self.assertTrue(report_id)

                # Also upload an Android-style crash payload
                apk_res = upload_error_report(
                    srv.base_url,
                    {
                        "source": "android_apk",
                        "code": "E2003",
                        "title": "Audio decode error",
                        "message": "Unknown wave format tw037.ogg",
                        "device_model": "TestPhone",
                    },
                    timeout=5.0,
                )
                self.assertTrue(apk_res["ok"], msg=apk_res)

                # 4. GET /api/reports
                with urllib.request.urlopen(
                    f"{srv.base_url}/api/reports?limit=10", timeout=5
                ) as resp:
                    listing = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(listing["ok"])
                    self.assertEqual(listing["count"], 2)
                    ids = [r["report_id"] for r in listing["reports"]]
                    self.assertIn(report_id, ids)

                # 5. GET /api/reports/<id>
                with urllib.request.urlopen(
                    f"{srv.base_url}/api/reports/{report_id}", timeout=5
                ) as resp:
                    fetched = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(fetched["ok"])
                    self.assertEqual(fetched["report"]["error"]["code"], "E4003")

            # After context exit, server should be stopped
            self.assertFalse(srv.is_running)

            # Uploading to empty URL fails cleanly without raising
            bad = upload_error_report("", {"hello": "world"})
            self.assertFalse(bad["ok"])
            self.assertIn("Empty", bad["error"])


class TestDeviceProbe(unittest.TestCase):
    def test_parsers(self) -> None:
        devs = parse_adb_devices_output(
            "List of devices attached\n"
            "192.168.3.24:42765     device product:foo model:Test_Phone device:bar\n"
            "emulator-5554          offline\n"
        )
        self.assertEqual(len(devs), 2)
        self.assertEqual(devs[0]["serial"], "192.168.3.24:42765")
        self.assertEqual(devs[0]["state"], "device")
        self.assertEqual(devs[1]["state"], "offline")

        self.assertEqual(parse_wm_size("Physical size: 1080x2400\n"), (1080, 2400))
        self.assertEqual(
            parse_wm_size("Physical size: 1080x2400\nOverride size: 720x1600\n"),
            (720, 1600),
        )
        self.assertEqual(parse_meminfo_total_mb("MemTotal:       11842560 kB\n"), 11565)

        shell_out = (
            "MODEL=Pixel 9 Pro\n"
            "MANUFACTURER=Google\n"
            "BRAND=google\n"
            "RELEASE=16\n"
            "SDK=36\n"
            "ABILIST=arm64-v8a\n"
            "ABI=arm64-v8a\n"
            "---WM_SIZE---\n"
            "Physical size: 1280x2856\n"
            "---MEMINFO---\n"
            "MemTotal:       15728640 kB\n"
        )
        info = parse_probe_shell_output("192.168.3.24:42765", shell_out)
        self.assertEqual(info.model, "Pixel 9 Pro")
        self.assertEqual(info.sdk_int, 36)
        self.assertEqual(info.abilist, ["arm64-v8a"])
        self.assertEqual(info.screen_width, 1280)
        self.assertEqual(info.screen_height, 2856)
        self.assertEqual(info.total_ram_mb, 15360)

        prof = compute_recommended_profile(info)
        self.assertEqual(prof.abis, ["arm64-v8a"])
        self.assertTrue(prof.is_64bit_only)
        self.assertEqual(prof.orientation, "sensorLandscape")
        self.assertTrue(prof.keep_original_quality)
        self.assertTrue(any("16KB" in n for n in prof.target_sdk_notes))

    def test_probe_missing_adb_raises_structured_error(self) -> None:
        with mock.patch("galaapk.device_probe.find_adb", return_value=None):
            with self.assertRaises(PorterError) as ctx:
                list_devices()
            self.assertEqual(ctx.exception.code, "E5001")

    def test_probe_device_mocked_adb(self) -> None:
        devices_proc = subprocess.CompletedProcess(
            args=["adb", "devices", "-l"],
            returncode=0,
            stdout="List of devices attached\nMOCK123 device model:MockPhone\n",
            stderr="",
        )
        shell_proc = subprocess.CompletedProcess(
            args=["adb", "-s", "MOCK123", "shell", "..."],
            returncode=0,
            stdout=(
                "MODEL=MockPhone\nMANUFACTURER=MockCo\nBRAND=mock\n"
                "RELEASE=14\nSDK=34\nABILIST=arm64-v8a,armeabi-v7a\nABI=arm64-v8a\n"
                "---WM_SIZE---\nPhysical size: 1080x2340\n"
                "---MEMINFO---\nMemTotal: 2097152 kB\n"
            ),
            stderr="",
        )
        with mock.patch("galaapk.device_probe.find_adb", return_value="adb"), mock.patch(
            "galaapk.device_probe.subprocess.run", side_effect=[devices_proc, shell_proc]
        ):
            dev = probe_device()
            self.assertEqual(dev.serial, "MOCK123")
            self.assertEqual(dev.sdk_int, 34)
            self.assertEqual(dev.total_ram_mb, 2048)
            prof = compute_recommended_profile(dev)
            self.assertFalse(prof.is_64bit_only)
            self.assertTrue(any("< 3 GB" in n for n in prof.notes))


class TestEncodingTools(unittest.TestCase):
    def test_detect_encodings(self) -> None:
        jp_text = "こんにちは、世界！テストスクリプト"
        zh_text = "你好，世界！这是中文汉化脚本内容。"

        self.assertEqual(
            detect_bytes_encoding(b"\xff\xfe" + jp_text.encode("utf-16-le"))[:2],
            ("utf-16-le", True),
        )
        self.assertEqual(
            detect_bytes_encoding(b"\xfe\xff" + jp_text.encode("utf-16-be"))[:2],
            ("utf-16-be", True),
        )
        self.assertEqual(
            detect_bytes_encoding(b"\xef\xbb\xbf" + jp_text.encode("utf-8"))[:2],
            ("utf-8-sig", True),
        )
        self.assertEqual(
            detect_bytes_encoding(jp_text.encode("utf-8"))[:2],
            ("utf-8", False),
        )
        self.assertEqual(
            detect_bytes_encoding(jp_text.encode("cp932"))[:2],
            ("cp932", False),
        )
        self.assertEqual(
            detect_bytes_encoding(zh_text.encode("gbk"))[:2],
            ("gbk", False),
        )
        self.assertEqual(
            detect_bytes_encoding(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR")[:2],
            ("binary", False),
        )

    def test_lossless_conversion_and_binary_protection(self) -> None:
        jp_text = "*start\n[cm]\nこんにちは、吉里吉里！\n"
        sjis_bytes = jp_text.encode("cp932")

        converted, src_enc = convert_text_bytes(sjis_bytes, target_encoding="utf-16")
        self.assertEqual(src_enc, "cp932")
        self.assertTrue(converted.startswith(b"\xff\xfe"))
        self.assertEqual(converted[2:].decode("utf-16-le"), jp_text)

        # Binary refusal
        png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x01"
        self.assertTrue(is_protected_binary("cg.png", png_bytes))
        with self.assertRaises(PorterError) as ctx:
            convert_text_bytes(png_bytes)
        self.assertEqual(ctx.exception.code, "E3002")

        with tempfile.TemporaryDirectory() as tmp:
            src_png = os.path.join(tmp, "bg.png")
            dst_png = os.path.join(tmp, "bg_out.png")
            with open(src_png, "wb") as f:
                f.write(png_bytes)
            with self.assertRaises(PorterError) as ctx2:
                convert_text_file_lossless(src_png, dst_png)
            self.assertEqual(ctx2.exception.code, "E3002")
            self.assertFalse(os.path.exists(dst_png))

            src_ks = os.path.join(tmp, "first.ks")
            dst_ks = os.path.join(tmp, "first_u16.ks")
            with open(src_ks, "wb") as f:
                f.write(sjis_bytes)
            res = convert_text_file_lossless(src_ks, dst_ks, target_encoding="utf-16")
            self.assertEqual(res.encoding, "utf-16-le-bom")
            self.assertTrue(res.has_bom)
            # Original untouched
            with open(src_ks, "rb") as f:
                self.assertEqual(f.read(), sjis_bytes)

    def test_scan_directory_and_xp3(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            # Loose GBK patch script
            with open(os.path.join(tmp, "patch.ks"), "wb") as f:
                f.write("这是中文补丁脚本内容测试".encode("gbk"))
            # Binary image that must be ignored
            with open(os.path.join(tmp, "title.png"), "wb") as f:
                f.write(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR")
            # Synthesized XP3 with Shift-JIS and UTF-16LE scripts
            xp3_path = os.path.join(tmp, "data.xp3")
            _build_test_xp3(
                xp3_path,
                {
                    "startup.tjs": "Scripts.execStorage('main.tjs'); // テスト\n".encode("cp932"),
                    "scenario/first.ks": b"\xff\xfe" + "こんにちは".encode("utf-16-le"),
                    "image/bg01.png": b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
                },
            )

            xp3_res = scan_xp3_encodings(xp3_path)
            self.assertEqual(len(xp3_res), 2)  # png skipped
            by_name = {r.path: r.encoding for r in xp3_res}
            self.assertEqual(by_name["startup.tjs"], "cp932")
            self.assertEqual(by_name["scenario/first.ks"], "utf-16-le")

            report = scan_directory_encodings(tmp, include_xp3=True)
            self.assertEqual(report.files_scanned, 3)
            self.assertIn("cp932", report.encoding_counts)
            self.assertIn("gbk", report.encoding_counts)
            # Mixed cp932 + gbk mismatch warning should be present
            self.assertTrue(any("Mixed legacy encodings" in m for m in report.mismatches))


class TestKrkrExporter(unittest.TestCase):
    def test_config_tjs_generation(self) -> None:
        opts = KrkrExportOptions(
            game_dir="g:/src",
            output_dir="g:/dst",
            font_face="Noto Sans CJK JP",
            control_preset="rpg_slg",
            crash_server_url="http://127.0.0.1:18765",
        )
        tjs = generate_galaapk_config_tjs(opts)
        self.assertIn("global.GALAAPK_CONFIG = %[", tjs)
        self.assertIn('"controlPreset" => "rpg_slg"', tjs)
        self.assertIn('"fontFace" => "Noto Sans CJK JP"', tjs)
        self.assertIn('"keepOriginalQuality" => true', tjs)

    def test_lossless_krkr_export(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            src_dir = os.path.join(tmp, "SampleGal")
            dst_dir = os.path.join(tmp, "ExportedGal")
            font_src = os.path.join(tmp, "custom.ttf")
            os.makedirs(src_dir, exist_ok=True)

            # Create sample game assets
            xp3_path = os.path.join(src_dir, "data.xp3")
            _build_test_xp3(
                xp3_path,
                {"startup.tjs": "System.inform('こんにちは');".encode("cp932")},
            )
            with open(xp3_path, "rb") as f:
                orig_xp3_bytes = f.read()

            ogg_bytes = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00FAKEOGG"
            with open(os.path.join(src_dir, "bgm.ogg"), "wb") as f:
                f.write(ogg_bytes)
            with open(os.path.join(src_dir, "Override.tjs"), "wb") as f:
                f.write(b"// original override\n")
            with open(os.path.join(src_dir, "wuvorbis.dll"), "wb") as f:
                f.write(b"MZ\x90\x00")
            with open(os.path.join(src_dir, "extrans.dll"), "wb") as f:
                f.write(b"MZ\x90\x00")
            with open(os.path.join(src_dir, "emoteplayer.dll"), "wb") as f:
                f.write(b"MZ\x90\x00")
            with open(os.path.join(src_dir, "backup_orig.rar"), "wb") as f:
                f.write(b"Rar!\x1a\x07\x00FAKEBACKUP")
            with open(font_src, "wb") as f:
                f.write(b"\x00\x01\x00\x00FAKEFONT")

            opts = KrkrExportOptions(
                game_dir=src_dir,
                output_dir=dst_dir,
                use_hardlinks=False,
                inject_compat_shim=True,
                font_path=font_src,
                font_face="CustomFont",
                control_preset="rpg_slg",
                crash_server_url="http://127.0.0.1:18765",
            )
            res = export_krkr_package(opts)

            # Lossless check: exported data.xp3 & bgm.ogg are byte-for-byte identical
            with open(os.path.join(dst_dir, "data.xp3"), "rb") as f:
                self.assertEqual(f.read(), orig_xp3_bytes)
            with open(os.path.join(dst_dir, "bgm.ogg"), "rb") as f:
                self.assertEqual(f.read(), ogg_bytes)

            # Source Override.tjs untouched, backed up in dst as Override_orig.tjs
            with open(os.path.join(src_dir, "Override.tjs"), "rb") as f:
                self.assertEqual(f.read(), b"// original override\n")
            self.assertTrue(os.path.isfile(os.path.join(dst_dir, "Override_orig.tjs")))

            # Injected files present and UTF-16LE BOM encoded
            for name in ("Override.tjs", "galaapk_config.tjs"):
                p = os.path.join(dst_dir, name)
                self.assertTrue(os.path.isfile(p))
                with open(p, "rb") as f:
                    raw = f.read()
                self.assertTrue(raw.startswith(b"\xff\xfe"))

            # Windows DLLs and backup archives excluded from export, recorded in metadata & warnings
            self.assertFalse(os.path.exists(os.path.join(dst_dir, "wuvorbis.dll")))
            self.assertFalse(os.path.exists(os.path.join(dst_dir, "backup_orig.rar")))
            self.assertIn("backup_orig.rar", res.excluded_backups)
            self.assertIn("wuvorbis.dll", res.detected_plugins)
            self.assertIn("extrans.dll", res.detected_plugins)
            self.assertIn("emoteplayer.dll", res.detected_plugins)
            self.assertTrue(any("E2004" in w for w in res.warnings))

            # Bundled font copied
            self.assertTrue(os.path.isfile(os.path.join(dst_dir, "fonts", "custom.ttf")))

            # Post-export lossless verification pass
            self.assertTrue(res.verified)
            self.assertEqual(res.verified_files, 3)  # data.xp3, bgm.ogg, Override.tjs->Override_orig.tjs
            self.assertEqual(res.verification_errors, [])

            # Tampering with exported file must be caught by verify_krkr_export
            with open(os.path.join(dst_dir, "bgm.ogg"), "ab") as f:
                f.write(b"CORRUPT")
            ok_after, v_cnt, v_errs = verify_krkr_export(
                src_dir, dst_dir, [("data.xp3", "data.xp3"), ("bgm.ogg", "bgm.ogg")]
            )
            self.assertFalse(ok_after)
            self.assertEqual(v_cnt, 1)
            self.assertTrue(any("Size mismatch" in e for e in v_errs))

            # README_MOBILE.txt contains plugin & encoding info
            self.assertTrue(os.path.isfile(res.readme_path))
            with open(res.readme_path, "r", encoding="utf-8") as f:
                readme = f.read()
            self.assertIn("wuvorbis.dll", readme)
            self.assertIn("cp932", readme)
            self.assertIn("Tyranor", readme)


if __name__ == "__main__":
    unittest.main()
