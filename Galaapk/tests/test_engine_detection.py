from __future__ import annotations

import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

from galaapk.detector import detect_game
from galaapk.pipeline import ConversionConfig, analyze_game, run_conversion
from galaapk.smart_recommend import compute_smart_plan


class EngineDetectionTests(unittest.TestCase):
    def test_wrapped_game_uses_inner_root_for_analysis_and_conversion(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            wrapper = base / "download"
            game = wrapper / "folder" / "title"
            game.mkdir(parents=True)
            (game / "0.txt").write_text("*define\ngame\n*start\n`Export test@\nend\n", encoding="utf-8")
            (game / "backup.7z.001").write_bytes(b"backup")
            result = analyze_game(str(wrapper))
            self.assertEqual(result.game_info.root_dir, str(game))
            self.assertEqual(result.game_info.engine, "NScripter")

            target = base / "converted.apk"
            def fake_builder(_template, output, hdp, *_args):
                self.assertIn(b"Export test", hdp.read_bytes())
                self.assertNotIn(b"backup.7z.001", hdp.read_bytes())
                Path(output).write_bytes(b"test APK")

            with patch("galaapk.pipeline.build_hiraku_apk", side_effect=fake_builder):
                converted = run_conversion(ConversionConfig(game_dir=str(wrapper), output_path=str(target)))
            self.assertEqual(converted.mode, "apk")
            self.assertEqual(Path(converted.output_path), target)

    def test_collection_lists_candidates_without_choosing_a_game(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for title, filename, header in (
                ("title 1", "data.noa", b"Entis\x1a"),
                ("title 2", "script.lpk", b"LPK1"),
            ):
                folder = root / title
                folder.mkdir()
                (folder / filename).write_bytes(header)
            result = analyze_game(str(root))
            self.assertEqual(result.game_info.root_dir, str(root))
            self.assertEqual(result.game_info.engine, "Game Collection")
            self.assertEqual(result.game_info.engine_evidence, ["title 1 → Entis GLS", "title 2 → Lucifen"])
            self.assertEqual(compute_smart_plan(result).available_modes, [])

    def test_unity_player_data_and_archive_only_are_distinct(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            store = root / "disc images"
            store.mkdir()
            (store / "game.zip.001").write_bytes(b"split archive")
            self.assertEqual(detect_game(str(store)).engine, "Archive Only")

            game = root / "game"
            data = game / "Title_Data"
            data.mkdir(parents=True)
            (game / "title.exe").touch()
            (game / "GameAssembly.dll").touch()
            (data / "globalgamemanagers").touch()
            info = detect_game(str(game))
            self.assertEqual(info.engine, "Unity")
            self.assertIn("IL2CPP", info.engine_evidence[0])

    def test_pac_header_distinguishes_two_engines(self) -> None:
        for header, engine in ((b"PAC ", "Softpal"), (b"PAC\0", "NeXAS")):
            with self.subTest(engine=engine), tempfile.TemporaryDirectory() as tmp:
                (Path(tmp) / "script.pac").write_bytes(header)
                self.assertEqual(detect_game(tmp).engine, engine)
