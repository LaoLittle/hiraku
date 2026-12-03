"""Regressions for the shared conversion and deployment workflow."""
from __future__ import annotations

import json
import tempfile
import unittest
import zipfile
from pathlib import Path

from galaapk.detector import detect_game
from galaapk.errors import PorterError
from galaapk.ir.assets import prepare_media
from galaapk.ir.spb import decode_spb
from galaapk.ir.backends.krkr_backend import emit_krkr_project
from galaapk.ir.backends.renpy_backend import emit_renpy_project
from galaapk.ir.frontends.nscripter_frontend import parse_nscripter, parse_nscripter_text
from galaapk.pipeline import (
    ConversionConfig,
    _report_from_log,
    _stage_file,
    run_conversion,
)


class ConversionWorkflowTest(unittest.TestCase):
    def test_numeric_conditionals_preserve_slot_aliases_and_report_unsupported_actions(self) -> None:
        project = parse_nscripter_text(
            "*start\nif %01=0 mov %2,4\nnotif %2=6 & %3=0 gosub *step\n"
            "if %2=4 goto *missing\nif %2=4 goto *step:inc %2\n*step\ninc %02\nreturn\n"
        )
        with tempfile.TemporaryDirectory() as folder:
            renpy = emit_renpy_project(project, str(Path(folder, "renpy")))
            krkr = emit_krkr_project(project, str(Path(folder, "krkr")))
            script = Path(renpy["script_rpy"]).read_text(encoding="utf-8")
            self.assertIn("globals().get('v_num_1', 0) == 0", script)
            self.assertIn("if not (globals().get('v_num_2', 0) == 6) and not (", script)
            self.assertIn("        call step", script)
            self.assertNotIn("jump missing", script)
            scenario = Path(krkr["scene_files"][0]).read_text(encoding="utf-8")
            self.assertIn("[eval exp=\"f.v_num_2 = 4\"]", scenario)
            self.assertIn("[call target=\"*step\"]", scenario)
            for result in (renpy, krkr):
                report = json.loads(Path(result["ir_report"]).read_text(encoding="utf-8"))
                self.assertEqual(report["nscripter_conditionals"]["emitted"], 2)
                self.assertEqual(len(report["nscripter_conditionals"]["pending"]), 2)

    def test_ir_export_resolves_a_script_reference_and_preserves_bytes(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "source"
            source.mkdir()
            script = source / "0.txt"
            script.write_text(
                '*define\ngame\n*start\nbg "scene.bmp",1\ndwaveloop 3,"effect.ogg"\ndwavestop 3\nend\n',
                encoding="ascii",
            )
            media = b"original media bytes"
            (source / "scene.bmp").write_bytes(media)
            (source / "effect.ogg").write_bytes(b"original audio bytes")

            project = parse_nscripter(str(source), encoding="utf-8")
            output = root / "renpy"
            report = prepare_media(project, detect_game(str(source)), output / "game", backend="renpy")
            emit_renpy_project(project, str(output))
            self.assertEqual(report["copied"], 2)
            self.assertEqual(report["unresolved"], 0)
            target = report["references"][0]["target"]
            self.assertEqual((output / "game" / target).read_bytes(), media)
            rendered = (output / "game" / "script.rpy").read_text(encoding="utf-8")
            self.assertIn(target, rendered)
            self.assertIn("play galaapk_se_3", rendered)
            self.assertIn("stop galaapk_se_3", rendered)

    def test_source_directory_cannot_be_the_destination(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder)
            script = source / "0.txt"
            script.write_text("*start\nend\n", encoding="ascii")
            config = ConversionConfig(
                game_dir=str(source), output_path=str(source / "nested"), output_mode="apk",
            )
            with self.assertRaises(PorterError) as ctx:
                run_conversion(config)
            self.assertEqual(ctx.exception.code, "E4002")
            self.assertEqual(list(source.iterdir()), [script])

    def test_failed_build_does_not_replace_a_previous_result(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            result = Path(folder) / "game.apk"
            result.write_bytes(b"previous APK")
            with self.assertRaises(RuntimeError):
                with _stage_file(str(result)) as staged:
                    Path(staged).write_bytes(b"incomplete build")
                    raise RuntimeError("build failed before signing")
            self.assertEqual(result.read_bytes(), b"previous APK")
            self.assertEqual(list(Path(folder).iterdir()), [result])

    def test_rpg_is_deferred_in_the_apk_pipeline(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "source"
            source.mkdir()
            resources = {"RPG_RT.ldb": b"\x0bLcfDataBase", "RPG_RT.lmt": b"\x0aLcfMapTree", "Map0001.lmu": b"map"}
            for name, data in resources.items():
                (source / name).write_bytes(data)
            (source / "backup.7z").write_bytes(b"backup")
            with self.assertRaises(PorterError) as error:
                run_conversion(ConversionConfig(game_dir=str(source), output_path=str(root / "rpg.apk")))
            self.assertEqual(error.exception.code, "E1002")
            self.assertFalse((root / "rpg.apk").exists())

    def test_mobile_error_parser_ignores_incomplete_native_log_lines(self) -> None:
        log = ('12-03 V SDL/APP : [GALAAPK_CRASH] {"error_code":"E6000","message":"fixture"}\n'
               '12-03 V SDL/APP : [GALAAPK_CRASH] {"error_code":"E6001"')
        self.assertEqual(_report_from_log(log), {"error_code": "E6000", "message": "fixture"})

    def test_spb_decode_keeps_original_color_samples(self) -> None:
        encoded = bytes.fromhex("0001000104080c")
        bitmap = decode_spb(encoded, 58)
        self.assertEqual(bitmap[:2], b"BM")
        self.assertEqual(bitmap[54:], b"\x04\x08\x0c\x00")

    def test_nscripter_sprites_standalone_and_conditional_emit_both_backends(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "source"
            source.mkdir()
            (source / "hero.bmp").write_bytes(b"BMfakebmp")
            script = source / "0.txt"
            script.write_text(
                '*start\n'
                'lsp 10,":c;hero.bmp",120,40,200\n'
                'lsph 5,":c;hero.bmp",10,20\n'
                'if %1=1 vsp 5,1\n'
                'if %1=2 lsp 8,":c;missing.bmp",0,0\n'
                'csp 10\n'
                'csp -1\n'
                'end\n',
                encoding="ascii",
            )

            info = detect_game(str(source))
            renpy_dir, krkr_dir = root / "renpy", root / "krkr"
            renpy_project = parse_nscripter(str(source), encoding="utf-8")
            krkr_project = parse_nscripter(str(source), encoding="utf-8")
            prepare_media(renpy_project, info, renpy_dir / "game", backend="renpy")
            prepare_media(krkr_project, info, krkr_dir, backend="krkr")
            emit_renpy_project(renpy_project, str(renpy_dir))
            emit_krkr_project(krkr_project, str(krkr_dir))

            rpy_options = (renpy_dir / "game" / "options.rpy").read_text(encoding="utf-8")
            self.assertIn('renpy.add_layer("galaapk_ons_sprites", above="master")', rpy_options)
            rpy_script = (renpy_dir / "game" / "script.rpy").read_text(encoding="utf-8")
            self.assertIn("$ galaapk_ons_load(10,", rpy_script)
            self.assertIn("$ galaapk_ons_visible(5, True)", rpy_script)
            self.assertIn("$ galaapk_ons_clear(-1)", rpy_script)
            # Missing sprite asset in conditional must stay pending rather than emitting broken image load
            rpy_report = json.loads((renpy_dir / "ir_report.json").read_text(encoding="utf-8"))
            self.assertEqual(rpy_report["nscripter_conditionals"]["emitted"], 1)
            self.assertEqual(len(rpy_report["nscripter_conditionals"]["pending"]), 1)

            krkr_first = (krkr_dir / "first.ks").read_text(encoding="utf-8")
            self.assertIn("[laycount layers=", krkr_first)
            krkr_scene = next((krkr_dir / "scenario").glob("*.ks")).read_text(encoding="utf-8")
            self.assertIn('[image storage="galaapk_assets/', krkr_scene)
            self.assertIn("layer=3]", krkr_scene)
            self.assertIn("[layopt layer=", krkr_scene)
            self.assertIn("[freeimage layer=", krkr_scene)
            krkr_report = json.loads((krkr_dir / "ir_report.json").read_text(encoding="utf-8"))
            self.assertEqual(krkr_report["nscripter_conditionals"]["emitted"], 1)
            self.assertEqual(len(krkr_report["nscripter_conditionals"]["pending"]), 1)

    def test_xp3_patcher_normalizes_narrow_scripts_to_utf16le_without_touching_media(self) -> None:
        import io
        import struct
        import zlib
        from galaapk.xp3_patcher import XP3_MAGIC, _make_xp3_file_entry, prepare_xp3_patch, stream_patched_xp3

        sjis_script = '// テスト\r\nScripts.execStorage("init.tjs");\r\n'.encode("cp932")
        gbk_script = '// 中文测试\r\nvar a = 1;\r\n'.encode("gbk")
        png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfakebinary\xff\xfe"

        with tempfile.TemporaryDirectory() as folder:
            src_xp3 = Path(folder) / "data.xp3"
            pos = 19  # 11 magic + 8 idx_off
            payload = bytearray()
            entries = bytearray()
            for name, raw in [("startup.tjs", sjis_script), ("cn.ks", gbk_script), ("bg.png", png_bytes)]:
                entries += _make_xp3_file_entry(name, pos + len(payload), raw)
                payload += raw
            idx_off = pos + len(payload)
            comp_idx = zlib.compress(bytes(entries))
            src_xp3.write_bytes(
                XP3_MAGIC + struct.pack("<Q", idx_off) + bytes(payload)
                + struct.pack("<BQQ", 1, len(comp_idx), len(entries)) + comp_idx
            )

            buf = io.BytesIO()
            prepared = prepare_xp3_patch(str(src_xp3), {}, normalize_narrow_scripts=True)
            stream_patched_xp3(str(src_xp3), buf, {}, prepared=prepared)
            patched = buf.getvalue()

            new_idx_off = struct.unpack_from("<Q", patched, 11)[0]
            _fl, csz, _usz = struct.unpack_from("<BQQ", patched, new_idx_off)
            idx_raw = zlib.decompress(patched[new_idx_off + 17 : new_idx_off + 17 + csz])
            extracted = {}
            p = 0
            while p + 12 <= len(idx_raw):
                tag, clen = struct.unpack_from("<4sQ", idx_raw, p)
                body = idx_raw[p + 12 : p + 12 + clen]
                p += 12 + clen
                if tag == b"File":
                    fn = None
                    soff = sorig = 0
                    p2 = 0
                    while p2 + 12 <= len(body):
                        t2, l2 = struct.unpack_from("<4sQ", body, p2)
                        c2 = body[p2 + 12 : p2 + 12 + l2]
                        p2 += 12 + l2
                        if t2 == b"info":
                            nlen = struct.unpack_from("<H", c2, 20)[0]
                            fn = c2[22 : 22 + nlen * 2].decode("utf-16le")
                        elif t2 == b"segm":
                            _sf, soff, sorig, _sc = struct.unpack_from("<IQQQ", c2, 0)
                    extracted[fn] = patched[soff : soff + sorig]

            self.assertTrue(extracted["startup.tjs"].startswith(b"\xff\xfe"))
            self.assertIn("テスト", extracted["startup.tjs"].decode("utf-16"))
            self.assertTrue(extracted["cn.ks"].startswith(b"\xff\xfe"))
            self.assertIn("中文测试", extracted["cn.ks"].decode("utf-16"))
            self.assertEqual(extracted["bg.png"], png_bytes)
