from __future__ import annotations

import hashlib
import json
import struct
import tempfile
import unittest
from pathlib import Path

from galaapk.ir.assets import color_rgb
from galaapk.ir.backends.krkr_backend import emit_krkr_project
from galaapk.ir.frontends.artemis_frontend import parse_artemis
from galaapk.ir.schema import IROp, IRProject, IRScene, Opcode


def _write_pfs(path: Path, entries: dict[str, bytes], *, encrypted: bool = False) -> None:
    names = [(name.encode("utf-8"), data) for name, data in entries.items()]
    index_size = 4 + sum(16 + len(name) for name, _ in names)
    offset = 7 + index_size
    index = bytearray(struct.pack("<I", len(names)))
    for name, data in names:
        index.extend(struct.pack("<I", len(name)) + name + struct.pack("<III", 0, offset, len(data)))
        offset += len(data)
    key = hashlib.sha1(index).digest()
    with path.open("wb") as stream:
        stream.write((b"pf8" if encrypted else b"pf6") + struct.pack("<I", index_size) + index)
        for _, data in names:
            stream.write(bytes(byte ^ key[i % len(key)] for i, byte in enumerate(data)) if encrypted else data)


class ArtemisKagBridgeTest(unittest.TestCase):
    """The on-device E6001 came from emitting a colour keyword as a KAG image storage."""

    def test_color_keyword_bg_never_reaches_kag_as_an_image_storage(self) -> None:
        project = IRProject("Colour", "Artemis", resolution=(1280, 720))
        project.scenes.append(IRScene("scene", [
            IROp(Opcode.BG, {"storage": "white"}),
            IROp(Opcode.BG, {"storage": "#336699"}),
            IROp(Opcode.BG, {"storage": "image/bg/room.png"}),
        ]))
        with tempfile.TemporaryDirectory() as folder:
            emit_krkr_project(project, folder)
            script = (Path(folder) / "scenario" / "scene.ks").read_text(encoding="utf-8")
        self.assertNotIn('storage="white"', script)
        self.assertNotIn('storage="#336699"', script)
        self.assertIn('storage="image/bg/room.png"', script)
        self.assertEqual(script.count("[freeimage layer=base page=fore]"), 2)

    def test_color_rgb_accepts_keywords_and_hex_only(self) -> None:
        self.assertEqual(color_rgb("white"), (255, 255, 255))
        self.assertEqual(color_rgb("#fff"), (255, 255, 255))
        self.assertEqual(color_rgb("#12ab34"), (18, 171, 52))
        self.assertIsNone(color_rgb("bg15a"))
        self.assertIsNone(color_rgb("image/bg/black"))

    def test_artemis_fg_and_cgdel_map_to_sprite_ops_and_qualify_paths(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "game"
            source.mkdir()
            _write_pfs(source / "root.pfs", {
                "system.ini": b"WIDTH = 1280\r\nHEIGHT = 720\r\n",
                "script/a.ast": (
                    'ast={block_00000={'
                    '{"bg",file="white",path=":bg/"},'
                    '{"bg",file="room",path=":bg/"},'
                    '{"fg",ch="A",file="shi_z2b0120",path=":fg/shi/z2/",id=34,lv=5,mode=3,mx=-40,my=0},'
                    '{"msgoff"},'
                    '{"cgdel",id=-1},'
                    '{"text"},lang="lang_00000"},'
                    'text={[1]={ja={{"Hello"}}}}}'
                ).encode("utf-8"),
                "image/bg/room.png": b"\x89PNG\r\n\x1a\nroom",
                "image/bg/white.png": b"\x89PNG\r\n\x1a\nwhite",
                "image/fg/shi/z2/shi_z2b0120.png": b"\x89PNG\r\n\x1a\nface",
            })

            project = parse_artemis(str(source), title="Bridge")
            self.assertEqual(project.resolution, (1280, 720))
            ops = list(project.all_ops())
            backgrounds = [op.args.get("storage") for op in ops if op.op == Opcode.BG.value]
            self.assertIn("image/bg/room", backgrounds)
            # A colour-named background that exists in the archive resolves to a real file.
            self.assertIn("image/bg/white", backgrounds)

            sprites = [op.args for op in ops if op.op == Opcode.CHARA.value]
            self.assertTrue(any(item.get("action") == "show"
                                and item.get("storage") == "image/fg/shi/z2/shi_z2b0120"
                                and item.get("sprite_slot") == 34 for item in sprites))
            self.assertTrue(any(item.get("action") == "clear" and item.get("sprite_slot") == -1
                                for item in sprites))
            self.assertTrue(any(op.op == Opcode.CLEAR_TEXT.value and op.args.get("hide_message")
                                for op in ops))


class ArtemisMediaResolutionTest(unittest.TestCase):
    def test_synthesised_color_asset_and_stem_audio_family(self) -> None:
        from galaapk.detector import detect_game
        from galaapk.ir.assets import prepare_media

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "game"
            source.mkdir()
            _write_pfs(source / "root.pfs", {
                "sound/bgm/bgm01_a.ogg": b"variant-a" * 64,
                "sound/bgm/bgm01_b.ogg": b"variant-b" * 64,
            })
            project = IRProject("Media", "Artemis", resolution=(320, 240))
            project.scenes.append(IRScene("scene", [
                IROp(Opcode.BG, {"storage": "white"}),
                IROp(Opcode.BGM, {"storage": "bgm01"}),
            ]))
            out = root / "out"
            report = prepare_media(project, detect_game(str(source)), out, backend="krkr")

            self.assertEqual(report["unresolved"], 0)
            bg_args = project.scenes[0].ops[0].args
            self.assertTrue(bg_args["storage"].startswith("galaapk_assets/color_white"))
            flat = out / bg_args["storage"]
            self.assertTrue(flat.is_file())
            self.assertEqual(flat.read_bytes()[:8], b"\x89PNG\r\n\x1a\n")
            self.assertEqual(project.scenes[0].ops[1].args["storage"],
                             report["references"][1]["target"] if len(report["references"]) > 1 else
                             project.scenes[0].ops[1].args["storage"])
            # The chosen variant is a real archive entry copied verbatim.
            copied = next(out.rglob("*.ogg"))
            self.assertIn(copied.read_bytes(), (b"variant-a" * 64, b"variant-b" * 64))

    def test_solid_png_is_full_resolution(self) -> None:
        from galaapk.ir.assets import _solid_png

        payload = _solid_png(37, 11, (10, 20, 30))
        self.assertEqual(struct.unpack(">II", payload[16:24]), (37, 11))


if __name__ == "__main__":
    unittest.main()
