"""Unit tests for galaapk.mcp_server (pure-API MCP tools)."""
from __future__ import annotations

import json
import os
import tempfile
import unittest
import zipfile

from galaapk import mcp_server as srv


class TestMcpServerTools(unittest.TestCase):
    def test_project_status_returns_valid_json(self) -> None:
        raw = srv.project_status()
        data = json.loads(raw)
        self.assertTrue(data["ok"])
        self.assertIn("base_dir", data)
        self.assertIn("templates", data)
        self.assertIn("crash_reports_count", data)

    def test_list_outputs_returns_valid_json(self) -> None:
        raw = srv.list_outputs()
        data = json.loads(raw)
        self.assertTrue(data["ok"])
        self.assertIsInstance(data["apks"], list)
        self.assertIsInstance(data["templates"], list)

    def test_crash_reports_list_and_get(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            # Empty store initially
            res0 = json.loads(srv.crash_reports_list(limit=10, storage_dir=td))
            self.assertTrue(res0["ok"])
            self.assertEqual(res0["total_count"], 0)

            # Seed one report via CrashReportStore
            store = srv.CrashReportStore(storage_dir=td)
            saved = store.save_report(
                {
                    "report_id": "mcp_test_001",
                    "source": "unit_test",
                    "error": {"code": "E9999", "title": "Test", "reason": "Synthetic"},
                }
            )
            self.assertEqual(saved["report_id"], "mcp_test_001")

            res1 = json.loads(srv.crash_reports_list(limit=10, storage_dir=td))
            self.assertTrue(res1["ok"])
            self.assertEqual(res1["total_count"], 1)

            got = json.loads(srv.crash_report_get("mcp_test_001", storage_dir=td))
            self.assertTrue(got["ok"])
            self.assertEqual(got["report"]["report_id"], "mcp_test_001")

            missing = json.loads(srv.crash_report_get("nonexistent_id", storage_dir=td))
            self.assertFalse(missing["ok"])
            self.assertIn("error", missing)

    def test_verify_apk_on_minimal_zip(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            apk = os.path.join(td, "sample.apk")
            with zipfile.ZipFile(apk, "w") as zf:
                zf.writestr("AndroidManifest.xml", b"dummy")
                zf.writestr("classes.dex", b"dummy")
                zf.writestr("resources.arsc", b"dummy")
                zf.writestr("lib/arm64-v8a/libkrkrsdl2.so", b"so")
                zf.writestr("assets/data.xp3", b"xp3")
            data = json.loads(srv.verify_apk(apk))
            self.assertTrue(data["ok"])
            self.assertTrue(data["has_manifest"])
            self.assertTrue(data["has_dex"])
            self.assertTrue(data["has_arsc"])
            self.assertEqual(data["abis"], ["arm64-v8a"])
            self.assertEqual(data["xp3_assets"], ["assets/data.xp3"])
            self.assertFalse(data["has_v2_signature"])

    def test_convert_text_file_and_scan_encodings(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            src = os.path.join(td, "script.ks")
            dst = os.path.join(td, "script_utf8.ks")
            sample = "こんにちは世界\r\n"
            with open(src, "wb") as f:
                f.write(sample.encode("cp932"))

            scan = json.loads(srv.scan_encodings(td, include_xp3=False))
            self.assertTrue(scan["ok"])
            self.assertIn("report", scan)

            conv = json.loads(srv.convert_text_file(src, dst, target_encoding="utf-8-sig"))
            self.assertTrue(conv["ok"])
            self.assertTrue(os.path.isfile(dst))
            with open(dst, "rb") as f:
                self.assertEqual(f.read().decode("utf-8-sig"), sample)

    def test_analyze_game_missing_dir_returns_structured_error(self) -> None:
        data = json.loads(srv.analyze_game(r"G:\Galaapk\__definitely_does_not_exist__"))
        self.assertFalse(data["ok"])
        self.assertIn("error", data)
        self.assertTrue(data["error"]["code"])

    def test_fastmcp_registers_expected_pure_api_tools(self) -> None:
        tools = list(srv.mcp._tool_manager._tools.keys())
        expected = {
            "list_games",
            "analyze_game",
            "inspect_xp3_archive",
            "scan_encodings",
            "convert_text_file",
            "build_apk",
            "verify_apk",
            "sign_apk",
            "list_outputs",
            "adb_devices",
            "adb_connect",
            "adb_install_and_launch",
            "adb_app_control",
            "adb_logcat",
            "adb_transfer_file",
            "adb_read_device_file",
            "crash_reports_list",
            "crash_report_get",
            "crash_server_control",
            "run_project_tests",
            "project_status",
        }
        self.assertTrue(expected.issubset(set(tools)), f"Missing: {expected - set(tools)}")
        # Confirm zero screen-recognition/screenshot tools
        for name in tools:
            self.assertNotIn("screen", name.lower())
            self.assertNotIn("ocr", name.lower())

    def test_crash_server_control_isolated_storage_dir(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            try:
                started = json.loads(srv.crash_server_control(action="start", host="127.0.0.1", port=0, storage_dir=td))
                self.assertTrue(started["ok"])
                self.assertTrue(started["running"])
                self.assertEqual(started["storage_dir"], td)
                st = json.loads(srv.crash_server_control(action="status"))
                self.assertEqual(st["storage_dir"], td)
            finally:
                srv.crash_server_control(action="stop")

    def test_adb_logcat_pid_and_cursors_and_strict_transfer_ok(self) -> None:
        from unittest import mock

        class _Proc:
            def __init__(self, rc: int, out: str = "", err: str = "") -> None:
                self.returncode = rc
                self.stdout = out
                self.stderr = err

        def _fake_adb(args, adb_path="", timeout=12.0):
            if "pidof" in args:
                return _Proc(0, "12345\n")
            if "date" in args:
                return _Proc(0, "12-03 06:10:00\n")
            if "logcat" in args:
                self.assertIn("--pid=12345", args)
                return _Proc(
                    0,
                    "12-03 06:09:58.100 12345 12345 I SDL/APP : start\n"
                    "12-03 06:09:59.250 12345 12345 I SDL/APP : ready\n",
                )
            if "push" in args:
                return _Proc(1, "", "adb: error: failed to copy")
            return _Proc(0, "")

        with mock.patch.object(srv, "_pick_serial", return_value="EMU-1"), mock.patch.object(
            srv, "_run_adb_raw", side_effect=_fake_adb
        ):
            lc = json.loads(srv.adb_logcat(device_serial="EMU-1", package_name="com.test.app"))
            self.assertTrue(lc["ok"])
            self.assertEqual(lc["pid"], "12345")
            self.assertEqual(lc["device_time"], "12-03 06:10:00")
            self.assertEqual(lc["start_cursor"], "12-03 06:09:58.100")
            self.assertEqual(lc["end_cursor"], "12-03 06:09:59.250")

            with tempfile.NamedTemporaryFile(delete=False) as tf:
                tmp_path = tf.name
            try:
                tr = json.loads(srv.adb_transfer_file("push", tmp_path, "/sdcard/x", device_serial="EMU-1"))
                self.assertFalse(tr["ok"])
                self.assertEqual(tr["stage"], "push")
                self.assertIn("failed to copy", tr["reason"])
            finally:
                os.unlink(tmp_path)


if __name__ == "__main__":
    unittest.main()
