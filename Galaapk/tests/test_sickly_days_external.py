"""Unit & integration tests for Track 3:
- galaapk/hxv4_analyzer.py (live verification against f:\\gal\\病弱妹)
- galaapk/external_data_builder.py (real signed Bootstrap APK + ADB dry-run deploy)
"""
from __future__ import annotations

import os
import struct
import tempfile
import unittest
import zipfile

from androguard.core.apk import APK
try:
    from loguru import logger as _loguru_logger
    _loguru_logger.disable("androguard")
except ImportError:
    pass

from galaapk.detector import inspect_xp3
from galaapk.external_data_builder import (
    build_external_data_apk,
    deploy_external_data_via_adb,
    generate_bootstrap_startup_tjs,
)
from galaapk.hxv4_analyzer import (
    LargeGameCompatibilityPlan,
    SicklyDaysPlan,
    analyze_hxv4_game,
    generate_rpg_slg_config_tjs,
)

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TEMPLATE_APK = os.path.join(REPO_ROOT, "templates", "krkrsdl2.apk")
SICKLY_DAYS_DIR = r"f:\gal\病弱妹"


def _zip_entry_data_offset(apk_path: str, zinfo: zipfile.ZipInfo) -> int:
    """Compute the exact byte offset of an entry's payload inside a ZIP/APK."""
    with open(apk_path, "rb") as f:
        f.seek(zinfo.header_offset)
        lh = f.read(30)
        sig, _ver, _flg, _comp, _mt, _md, _crc, _csz, _usz, nlen, elen = struct.unpack(
            "<IHHHHHIIIHH", lh
        )
        if sig != 0x04034B50:
            raise AssertionError(f"Invalid local file header signature for {zinfo.filename}")
        return zinfo.header_offset + 30 + nlen + elen


class TestHxv4AnalyzerSicklyDays(unittest.TestCase):
    """Live tests against f:\\gal\\病弱妹 (Sickly Days)."""

    def setUp(self) -> None:
        if not os.path.isdir(SICKLY_DAYS_DIR):
            self.skipTest(f"Live game directory not found: {SICKLY_DAYS_DIR}")

    def test_analyze_sickly_days_live(self) -> None:
        plan = analyze_hxv4_game(SICKLY_DAYS_DIR)
        self.assertIsInstance(plan, LargeGameCompatibilityPlan)
        self.assertIsInstance(plan, SicklyDaysPlan)
        self.assertEqual(plan.engine, "KiriKiri")

        # 1. Hxv4 XP3 detection (all 6 XP3s)
        self.assertTrue(plan.has_hxv4)
        for expected_xp3 in (
            "data.xp3",
            "eventx.xp3",
            "patch_append1.xp3",
            "patch_append1_evx.xp3",
            "upgrade.xp3",
            "voice.xp3",
        ):
            self.assertIn(expected_xp3, plan.hxv4_archives)

        # 2. .sig RSA signatures & version.dll hook
        self.assertGreaterEqual(len(plan.sig_files), 3)
        self.assertIn("data.xp3.sig", plan.sig_files)
        self.assertTrue(plan.has_version_dll_hook)
        self.assertTrue(plan.has_steam_bridge)

        # 3. E-mote / PSB / PSD & Win32 plugin detection
        self.assertTrue(plan.has_emote_psb)
        blocker_lower = {p.lower() for p in plan.blocker_plugins}
        self.assertTrue({"emoteplayer.dll", "psbfile.dll", "psd.dll"}.issubset(blocker_lower))
        warning_lower = {p.lower() for p in plan.warning_plugins}
        self.assertTrue(
            {"wuopus.dll", "wuvorbis.dll", "kagparserex.dll", "alphamovie.dll"}.issubset(
                warning_lower
            )
        )

        # 4. 3.0+ GB .rar backup exclusion vs >2 GiB true game size
        self.assertEqual(len(plan.backup_archives), 1)
        self.assertTrue(plan.backup_archives[0].lower().endswith(".rar"))
        self.assertGreater(plan.backup_archive_bytes, 2_900_000_000)
        self.assertTrue(plan.exceeds_single_apk_limit)
        self.assertGreater(plan.total_game_bytes, 3_000_000_000)

        # 5. RPG save state metadata from 0/remote/datasc.ksd & datasu.ksd
        rpg = plan.rpg_state
        self.assertTrue(rpg.is_rpg_detected)
        self.assertIsNotNone(rpg.tier)
        self.assertIsNotNone(rpg.curhp)
        self.assertIsNotNone(rpg.maxhp)
        self.assertIsNotNone(rpg.daysleft)
        self.assertIsNotNone(rpg.happiness)
        self.assertIsNotNone(rpg.rpgview)
        self.assertGreater(len(rpg.slot_snapshots), 0)
        self.assertGreater(rpg.cg_unlocked_count, 0)
        self.assertGreater(rpg.scenes_read_count, 0)
        self.assertTrue(any("思源黑体" in f for f in rpg.preferred_fonts))

        # 6. Structured blockers, PC steps, and rpg_slg galaapk_config.tjs
        categories = {b.category for b in plan.blockers}
        self.assertTrue({"hxv4", "emote_psb", "size_limit"}.issubset(categories))
        self.assertGreaterEqual(len(plan.pc_preprocessing_steps), 4)
        self.assertEqual(plan.recommended_strategy, "pc_decrypt_then_external_data_apk")

        self.assertIn('"controlPreset" => "rpg_slg"', plan.config_tjs)
        self.assertIn('"hoverBeforeClick" => true', plan.config_tjs)
        self.assertIn('"quickSaveGesture"', plan.config_tjs)

        # Serialization & report formatting
        as_dict = plan.to_dict()
        self.assertTrue(as_dict["has_hxv4"])
        self.assertTrue(as_dict["rpg_state"]["is_rpg_detected"])
        report = plan.format_report()
        self.assertIn("Hxv4", report)
        self.assertIn("KirikiriTools", report)

    def test_generate_rpg_slg_config_tjs(self) -> None:
        tjs = generate_rpg_slg_config_tjs(
            font_face="SimHei",
            quick_save_slot=3,
            extra_config={"customFlag": True},
        )
        self.assertIn('"controlPreset" => "rpg_slg"', tjs)
        self.assertIn('"fontFace" => "SimHei"', tjs)
        self.assertIn('"quickSaveSlot" => 3', tjs)
        self.assertIn('"customFlag" => true', tjs)
        self.assertIn("return global.galaapk_config;", tjs)


class TestExternalDataBootstrapApk(unittest.TestCase):
    """Build and verify a real signed External-Data Bootstrap APK."""

    def setUp(self) -> None:
        if not os.path.isfile(TEMPLATE_APK):
            self.skipTest(f"Template APK not found: {TEMPLATE_APK}")

    def test_bootstrap_startup_tjs_contents(self) -> None:
        pkg = "com.galaapk.sicklydays_demo"
        tjs = generate_bootstrap_startup_tjs(
            package_name=pkg,
            app_name="Sickly Days",
            extra_xp3_names=["upgrade.xp3", "eventx.xp3"],
        )
        self.assertIn(f"/sdcard/Android/data/{pkg}/files/", tjs)
        self.assertIn(f"/data/user/0/{pkg}/files/", tjs)
        self.assertIn("data.xp3>", tjs)
        for arc in ("patch.xp3", "voice.xp3", "evimage.xp3", "fgimage.xp3", "bg.xp3", "bgm.xp3", "upgrade.xp3"):
            self.assertIn(f'"{arc}"', tjs)
        self.assertIn('Scripts.execStorage(targetStartup)', tjs)
        self.assertIn("_galaapk_showMissingDataScreen", tjs)

    def test_build_and_verify_signed_bootstrap_apk(self) -> None:
        target_pkg = "com.galaapk.sicklydays_ext"
        config_tjs = generate_rpg_slg_config_tjs(font_face="SimHei")

        with tempfile.TemporaryDirectory() as tmp:
            out_apk = os.path.join(tmp, "sickly_days_bootstrap.apk")
            keystore_dir = os.path.join(tmp, "keystore")
            game_dir = SICKLY_DAYS_DIR if os.path.isdir(SICKLY_DAYS_DIR) else None

            res = build_external_data_apk(
                template_apk=TEMPLATE_APK,
                output_apk=out_apk,
                keystore_dir=keystore_dir,
                app_name="Sickly Days",
                package_name=target_pkg,
                game_dir=game_dir,
                extra_xp3_names=["voice.xp3", "evimage.xp3"],
                abis=["arm64-v8a"],
                orientation="landscape",
                config_tjs=config_tjs,
            )

            self.assertTrue(os.path.isfile(out_apk))
            # Must be lightweight (<25 MB)
            self.assertLess(res.apk_size_bytes, 25 * 1024 * 1024)
            self.assertGreater(res.apk_size_bytes, 5 * 1024 * 1024)
            self.assertEqual(res.package_name, target_pkg)
            self.assertEqual(res.external_data_dir, f"/sdcard/Android/data/{target_pkg}/files/")
            self.assertEqual(res.included_abis, ["arm64-v8a"])

            # Verify with androguard: APK v2 signature, AndroidManifest.xml, classes.dex
            apk = APK(out_apk)
            self.assertTrue(apk.is_signed_v2(), "Bootstrap APK must be APK Signature Scheme v2 signed")
            self.assertEqual(apk.get_package(), target_pkg)
            self.assertEqual(apk.get_app_name(), "Sickly Days")

            dex_bytes = apk.get_dex()
            self.assertIsNotNone(dex_bytes)
            self.assertIn(b"KRKRSDL2_PATH", dex_bytes)
            self.assertIn(b"nativeLibraryDir", dex_bytes)

            # Verify 16 KB alignment of every .so and 4-byte alignment of assets/data.xp3 & resources.arsc
            so_count = 0
            with zipfile.ZipFile(out_apk, "r") as zf:
                for zinfo in zf.infolist():
                    if zinfo.filename.endswith(".so"):
                        so_count += 1
                        self.assertEqual(zinfo.compress_type, zipfile.ZIP_STORED)
                        off = _zip_entry_data_offset(out_apk, zinfo)
                        self.assertEqual(
                            off % 16384,
                            0,
                            f"{zinfo.filename} is not 16KB-aligned (offset={off})",
                        )
                    elif zinfo.filename in ("assets/data.xp3", "resources.arsc"):
                        self.assertEqual(zinfo.compress_type, zipfile.ZIP_STORED)
                        off = _zip_entry_data_offset(out_apk, zinfo)
                        self.assertEqual(
                            off % 4,
                            0,
                            f"{zinfo.filename} is not 4-byte aligned (offset={off})",
                        )

                # Extract tiny bootstrap assets/data.xp3 and inspect with detector.inspect_xp3
                xp3_tmp = os.path.join(tmp, "extracted_data.xp3")
                with open(xp3_tmp, "wb") as xf:
                    xf.write(zf.read("assets/data.xp3"))

            self.assertGreater(so_count, 0)

            xp3_info = inspect_xp3(xp3_tmp, collect_entries=True)
            self.assertIsNone(xp3_info.error)
            self.assertEqual(xp3_info.protection, "plain")
            self.assertFalse(xp3_info.is_encrypted)
            self.assertEqual(xp3_info.encrypted_files, 0)
            self.assertIn("startup.tjs", xp3_info.entries)
            self.assertIn("Override.tjs", xp3_info.entries)
            self.assertIn("galaapk_config.tjs", xp3_info.entries)
            self.assertTrue(
                any(e.startswith("galaapk_font.") for e in xp3_info.entries),
                f"Expected bundled CJK font in bootstrap data.xp3, got: {xp3_info.entries}",
            )


class TestExternalDataAdbDeploy(unittest.TestCase):
    """Test ADB external data deployment planning (dry_run=True)."""

    def test_deploy_dry_run_sickly_days_live(self) -> None:
        if not os.path.isdir(SICKLY_DAYS_DIR):
            self.skipTest(f"Live game directory not found: {SICKLY_DAYS_DIR}")

        pkg = "com.galaapk.sicklydays_test"
        res = deploy_external_data_via_adb(
            serial="emulator-5554",
            package_name=pkg,
            game_dir=SICKLY_DAYS_DIR,
            dry_run=True,
        )
        self.assertTrue(res.success)
        self.assertTrue(res.dry_run)
        self.assertEqual(res.remote_dir, f"/sdcard/Android/data/{pkg}/files/")

        pushed_names = {f.filename for f in res.files}
        self.assertEqual(
            pushed_names,
            {
                "data.xp3",
                "eventx.xp3",
                "patch_append1.xp3",
                "patch_append1_evx.xp3",
                "upgrade.xp3",
                "voice.xp3",
            },
        )
        # .rar backup must be excluded
        self.assertEqual(len(res.excluded_backups), 1)
        self.assertTrue(res.excluded_backups[0].lower().endswith(".rar"))
        # Win32 .exe/.dll/.sig must be excluded
        excl_win = set(res.excluded_win32)
        self.assertIn("sickly_days.exe", excl_win)
        self.assertIn("version.dll", excl_win)
        self.assertIn("steam_api.dll", excl_win)
        self.assertIn("data.xp3.sig", excl_win)

        # Commands: 1 mkdir + 6 push commands
        self.assertEqual(len(res.commands), 7)
        self.assertEqual(
            res.commands[0],
            ["adb", "-s", "emulator-5554", "shell", "mkdir", "-p", f"/sdcard/Android/data/{pkg}/files/"],
        )
        for cmd in res.commands[1:]:
            self.assertEqual(cmd[:4], ["adb", "-s", "emulator-5554", "push"])
            self.assertTrue(cmd[5].startswith(f"/sdcard/Android/data/{pkg}/files/"))

    def test_deploy_dry_run_synthetic_exclusions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            for fn, sz in (
                ("data.xp3", 1024),
                ("voice.xp3", 2048),
                ("plugin.xp3", 512),
                ("backup.rar", 4096),
                ("archive.zip", 4096),
                ("extra.7z", 4096),
                ("game.exe", 512),
                ("version.dll", 512),
                ("data.xp3.sig", 212),
            ):
                with open(os.path.join(tmp, fn), "wb") as f:
                    f.write(b"\x00" * sz)

            res = deploy_external_data_via_adb(
                serial="TEST123",
                package_name="com.galaapk.demo",
                game_dir=tmp,
                dry_run=True,
            )
            self.assertTrue(res.success)
            self.assertEqual([f.filename for f in res.files], ["data.xp3", "voice.xp3"])
            self.assertEqual(res.total_push_bytes, 3072)
            self.assertEqual(set(res.excluded_backups), {"backup.rar", "archive.zip", "extra.7z"})
            self.assertEqual(
                set(res.excluded_win32),
                {"plugin.xp3", "game.exe", "version.dll", "data.xp3.sig"},
            )


if __name__ == "__main__":
    unittest.main()
