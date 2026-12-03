"""Unit tests for Simple Mode smart recommendations and Anime Dual-Mode GUI."""
from __future__ import annotations

import unittest

from galaapk.detector import GameInfo
from galaapk.pipeline import AnalysisResult, DeviceSummary
from galaapk.smart_recommend import DEVICE_PRESETS, compute_smart_plan


class TestSmartRecommend(unittest.TestCase):
    def test_adb_live_device_overrides_preset_with_new_recommendation(self) -> None:
        info = GameInfo(name="TestKRKR", engine="KiriKiri2", root_dir="f:/gal/test", total_size=300 * 1024 * 1024)
        analysis = AnalysisResult(
            game_info=info,
            detected_encodings={"shift_jis": 12},
            primary_encoding="shift_jis",
            encryption_summary="明文 XP3",
            has_encrypted_xp3=False,
            recommended_mode="apk",
        )
        dev = DeviceSummary(
            serial="ABC123",
            model="2407FRK8EC",
            android_version="16",
            api_level=36,
            abis=["arm64-v8a"],
            recommended_abis=["arm64-v8a"],
            recommended_orientation="sensorLandscape",
            recommended_notes=["纯 64 位 Android 16 推荐"],
        )
        plan = compute_smart_plan(analysis, connected_device=dev, preset_id="legacy_android")
        self.assertEqual(plan.recommended_mode, "apk")
        self.assertEqual(plan.abis, ["arm64-v8a"])
        self.assertIn("ADB", plan.device_source_badge)
        self.assertTrue(plan.lossless_quality)
        self.assertEqual(plan.available_modes, ["apk"])

    def test_large_kirikiri_still_has_only_one_output_mode(self) -> None:
        info = GameInfo(name="HugeGame", engine="KiriKiriZ", root_dir="f:/gal/huge", total_size=3 * 1024**3)
        analysis = AnalysisResult(
            game_info=info,
            encryption_summary="明文 XP3",
            has_encrypted_xp3=False,
            recommended_mode="apk",
        )
        plan = compute_smart_plan(analysis, connected_device=None, preset_id="xiaomi_hyperos")
        self.assertEqual(plan.recommended_mode, "apk")
        self.assertEqual(plan.abis, ["arm64-v8a"])
        self.assertEqual(plan.available_modes, ["apk"])

    def test_nscripter_offers_hiraku_apk_only(self) -> None:
        info = GameInfo(name="Suisen", engine="NScripter", root_dir="f:/gal/suisen", total_size=314 * 1024**2)
        analysis = AnalysisResult(
            game_info=info,
            recommended_mode="apk",
        )
        plan = compute_smart_plan(analysis, connected_device=None, preset_id="tablet_fold")
        self.assertEqual(plan.recommended_mode, "apk")
        self.assertEqual(plan.orientation, "auto")
        self.assertEqual(plan.quick_formats, [("apk", "Hiraku APK")])

    def test_any_to_any_cross_engine_backends_ons_and_hiraku(self) -> None:
        import tempfile
        from pathlib import Path
        from galaapk.ir.schema import IROp, IRProject, IRScene, Opcode
        from galaapk.ir.backends.ons_backend import emit_ons_project
        from galaapk.ir.backends.hiraku_backend import emit_hiraku_assets

        proj = IRProject(
            title="CrossTest",
            source_engine="KiriKiri",
            scenes=[
                IRScene(
                    name="scene01",
                    ops=[
                        IROp(Opcode.BG, {"storage": "room.png"}),
                        IROp(Opcode.SAY, {"speaker": "Sora", "text": "早上好。"}),
                    ],
                )
            ],
        )
        with tempfile.TemporaryDirectory() as tmp:
            ons_dir = Path(tmp) / "out_ons"
            ons_res = emit_ons_project(proj, str(ons_dir))
            script = Path(ons_res["script_path"]).read_text(encoding="utf-8")
            self.assertIn("*define", script)
            self.assertIn("【Sora】早上好。@", script)

            hiraku_dir = Path(tmp) / "out_hiraku"
            hk_res = emit_hiraku_assets(proj, hiraku_dir)
            hks = (hiraku_dir / "startup.hks").read_text(encoding="utf-8")
            hson = (hiraku_dir / "settings.hson").read_text(encoding="utf-8")
            self.assertIn("say('Sora', '早上好。')", hks)
            self.assertIn('startup: "startup.hks"', hson)
            self.assertEqual(hk_res["unimplemented_ops"], {"BG": 1})

    def test_frosted_web_ui_server_serves_html_assets_and_api(self) -> None:
        import json
        import urllib.request
        from galaapk.web_ui import start_web_server

        server, _state, url = start_web_server(port=0)
        try:
            with urllib.request.urlopen(url, timeout=5) as r:
                html = r.read().decode("utf-8")
                self.assertEqual(r.status, 200)
                self.assertIn("backdrop-filter", html)
                self.assertIn("bg_sakura_sky.jpg", html)
            with urllib.request.urlopen(url + "api/state", timeout=5) as r:
                data = json.loads(r.read().decode("utf-8"))
                self.assertIn("wallpapers", data)
                self.assertIn("plan", data)
            with urllib.request.urlopen(url + "assets/bg_sakura_sky.jpg", timeout=5) as r:
                self.assertEqual(r.status, 200)
                self.assertGreater(len(r.read()), 10000)
        finally:
            server.shutdown()
            server.server_close()

    def test_legacy_format_override_cannot_switch_backend(self) -> None:
        info = GameInfo(name="TestKRKR", engine="KiriKiri2", root_dir="f:/gal/test", total_size=200 * 1024**2)
        analysis = AnalysisResult(game_info=info, encryption_summary="明文 XP3")
        plan = compute_smart_plan(analysis, user_format_override="krkr")
        self.assertEqual(plan.recommended_mode, "apk")
        self.assertIn("Hiraku", plan.action_button_text)

    def test_32_bit_device_cannot_build_hiraku_apk(self) -> None:
        info = GameInfo(name="Game", engine="NScripter", root_dir="unused", total_size=12)
        device = DeviceSummary(serial="legacy", api_level=28, abis=["armeabi-v7a"])
        plan = compute_smart_plan(AnalysisResult(game_info=info), connected_device=device)
        self.assertEqual(plan.abis, ["arm64-v8a"])
        self.assertEqual(plan.available_modes, [])
        self.assertGreaterEqual(len(DEVICE_PRESETS), 5)


if __name__ == "__main__":
    unittest.main()
