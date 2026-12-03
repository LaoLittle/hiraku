"""Unit tests for Track 2: Unified IR, KAG/NScripter frontends, Ren'Py/KRKR backends, and AI Rule Engine."""
from __future__ import annotations

import io
import json
import os
import tempfile
import unittest
import urllib.error
from unittest.mock import patch

from galaapk.ir import (
    CustomRule,
    IROp,
    IRProject,
    IRScene,
    Opcode,
    RuleLibrary,
    analyze_unknown_ops_with_llm,
    apply_rules_to_project,
    emit_krkr_project,
    emit_renpy_project,
    parse_kag_script,
    parse_kag_texts,
    parse_kag_xp3,
    parse_nscripter_file,
    parse_nscripter_text,
)


NARCISSU_NSCRIPT = r"f:\gal\水仙\nscript.dat"
SAMPLE_XP3 = r"f:\gal\の23女324\data.xp3"


SAMPLE_KAG_SCRIPT = """\
; Sample KAG3 scenario
*start|Opening
[bg storage="bg_room.jpg" time=500 method=crossfade]
[playbgm storage="bgm01.ogg" loop=true]
[image storage="alice_smile.png" layer=1 page=fore left=200 top=50 visible=true]
【Alice】Hello there![p]
[playse storage="door.wav" buf=0]
[playvoice storage="vo_001.ogg"]
[eval exp="f.met_alice = 1"]
[if exp="f.met_alice == 1"]
[wait time=300]
[trans method=crossfade time=400]
[endif]
[my_custom_shake amp=12 duration=500]
[link target="*route_a"]Go left[endlink][r]
[link target="*route_b"]Go right[endlink][r]
[s]

*route_a
[freeimage layer=1]
[stopbgm]
[call storage="sub.ks" target="*helper"]
[jump target="*ending"]

*route_b
[button graphic="btn_ok.png" target="*ending"]

*ending
[cm]
[return]
"""


SAMPLE_NSCRIPTER_SCRIPT = """\
;mode800
*define
caption "Sample NScripter Novel"
game
*start
bg "bg/sky.jpg", 10
ld l, "chara/hero.png", 2
mp3loop "bgm/theme.mp3"
dwave 0, "se/wind.wav"
mov %flag, 1
inc %flag
dec %flag
`【Hero】Welcome to the rooftop.\\
@
if %flag == 1 goto *branch_a
select "Stay here", *branch_a, "Leave", *branch_b
*branch_a
cl l, 2
stop
gosub *subroutine
wait 500
print 10
custom_ns_fx 1, 2, 3
*branch_b
return
*subroutine
return
"""


class TestIRSchema(unittest.TestCase):
    def test_json_roundtrip_and_summary(self) -> None:
        proj = IRProject(
            title="RoundTrip Test",
            source_engine="kag3",
            resolution=(1280, 720),
            scenes=[
                IRScene(
                    name="intro",
                    ops=[
                        IROp(Opcode.LABEL, {"name": "start"}, "intro.ks", 1, "*start"),
                        IROp("bg", {"storage": "sky.png"}, "intro.ks", 2, "[bg storage=sky.png]"),
                        IROp(Opcode.SAY, {"speaker": "Bob", "text": "Hi"}, "intro.ks", 3, "Bob: Hi"),
                        IROp(
                            Opcode.UNKNOWN,
                            {"command": "weird_tag", "attrs": {"x": "1"}},
                            "intro.ks",
                            4,
                            "[weird_tag x=1]",
                        ),
                    ],
                )
            ],
            unknown_ops=[
                IROp(
                    Opcode.UNKNOWN,
                    {"command": "weird_tag", "attrs": {"x": "1"}},
                    "intro.ks",
                    4,
                    "[weird_tag x=1]",
                )
            ],
            assets_manifest={"bg": ["sky.png"]},
            metadata={"author": "test"},
        )

        raw_json = proj.to_json()
        restored = IRProject.from_json(raw_json)
        self.assertEqual(restored.title, "RoundTrip Test")
        self.assertEqual(restored.source_engine, "kag3")
        self.assertEqual(restored.resolution, (1280, 720))
        self.assertEqual(len(restored.scenes), 1)
        self.assertEqual(restored.scenes[0].ops[1].op, Opcode.BG.value)
        self.assertEqual(len(restored.unknown_ops), 1)
        self.assertEqual(restored.assets_manifest, {"bg": ["sky.png"]})

        summary = restored.summary()
        self.assertEqual(summary["total_ops"], 4)
        self.assertEqual(summary["unknown_op_count"], 1)
        self.assertEqual(summary["op_counts"]["BG"], 1)
        self.assertEqual(summary["unknown_command_counts"]["weird_tag"], 1)


class TestKAGFrontendAndRoundTrip(unittest.TestCase):
    def test_kag_to_ir_to_renpy_and_krkr(self) -> None:
        proj = parse_kag_texts({"first.ks": SAMPLE_KAG_SCRIPT}, title="KAG Demo")
        self.assertEqual(proj.source_engine, "kag3")
        self.assertEqual(len(proj.scenes), 1)

        ops = proj.scenes[0].ops
        op_types = [o.op for o in ops]
        for expected in (
            Opcode.LABEL.value,
            Opcode.BG.value,
            Opcode.BGM.value,
            Opcode.CHARA.value,
            Opcode.SAY.value,
            Opcode.SE.value,
            Opcode.VOICE.value,
            Opcode.SET_VAR.value,
            Opcode.IF.value,
            Opcode.WAIT.value,
            Opcode.TRANS.value,
            Opcode.UNKNOWN.value,
            Opcode.CHOICE.value,
            Opcode.STOP_BGM.value,
            Opcode.CALL.value,
            Opcode.JUMP.value,
            Opcode.CLEAR_TEXT.value,
            Opcode.RETURN.value,
        ):
            self.assertIn(expected, op_types, f"Missing opcode {expected}")

        # Unknown macro recorded
        self.assertEqual(len(proj.unknown_ops), 1)
        self.assertEqual(proj.unknown_ops[0].args["command"], "my_custom_shake")

        # Assets manifest populated
        self.assertIn("bg_room.jpg", proj.assets_manifest.get("bg", []))
        self.assertIn("alice_smile.png", proj.assets_manifest.get("chara", []))
        self.assertIn("bgm01.ogg", proj.assets_manifest.get("bgm", []))
        self.assertIn("door.wav", proj.assets_manifest.get("se", []))
        self.assertIn("vo_001.ogg", proj.assets_manifest.get("voice", []))

        with tempfile.TemporaryDirectory() as tmp:
            # Emit Ren'Py
            renpy_dir = os.path.join(tmp, "renpy_out")
            rpy_res = emit_renpy_project(proj, renpy_dir)
            self.assertTrue(os.path.isfile(rpy_res["options_rpy"]))
            self.assertTrue(os.path.isfile(rpy_res["script_rpy"]))
            self.assertTrue(os.path.isfile(rpy_res["ir_report"]))

            with open(rpy_res["script_rpy"], "r", encoding="utf-8") as f:
                rpy_script = f.read()
            self.assertIn('scene expression "bg_room.jpg"', rpy_script)
            self.assertIn('play music "bgm01.ogg"', rpy_script)
            self.assertIn('"Alice" "Hello there!"', rpy_script)
            self.assertIn("menu:", rpy_script)
            self.assertIn("TODO [UNKNOWN]", rpy_script)
            self.assertIn("my_custom_shake", rpy_script)

            # Emit KRKR
            krkr_dir = os.path.join(tmp, "krkr_out")
            krkr_res = emit_krkr_project(proj, krkr_dir)
            self.assertTrue(os.path.isfile(krkr_res["startup_tjs"]))
            self.assertTrue(os.path.isfile(krkr_res["first_ks"]))
            self.assertTrue(os.path.isfile(krkr_res["ir_report"]))
            self.assertEqual(len(krkr_res["scene_files"]), 1)

            # Round-trip re-parse emitted KRKR .ks
            with open(krkr_res["scene_files"][0], "r", encoding="utf-8") as f:
                emitted_ks = f.read()
            reparsed_scene = parse_kag_script(emitted_ks, scene_name="reparse")
            reparsed_types = {o.op for o in reparsed_scene.ops}
            self.assertIn(Opcode.BG.value, reparsed_types)
            self.assertIn(Opcode.BGM.value, reparsed_types)
            self.assertIn(Opcode.SAY.value, reparsed_types)
            self.assertIn(Opcode.CHOICE.value, reparsed_types)
            self.assertIn(Opcode.JUMP.value, reparsed_types)

    @unittest.skipUnless(os.path.isfile(SAMPLE_XP3), "Sample XP3 archive not present")
    def test_kag_xp3_real_archive(self) -> None:
        proj = parse_kag_xp3(SAMPLE_XP3, max_files=5)
        self.assertEqual(proj.source_engine, "kag3")
        self.assertGreater(len(proj.scenes), 0)
        total_ops = sum(len(s.ops) for s in proj.scenes)
        self.assertGreater(total_ops, 0)


class TestNScripterFrontendAndBackends(unittest.TestCase):
    def test_synthetic_nscripter_to_ir_and_backends(self) -> None:
        proj = parse_nscripter_text(SAMPLE_NSCRIPTER_SCRIPT)
        self.assertEqual(proj.title, "Sample NScripter Novel")
        self.assertEqual(proj.resolution, (800, 600))
        op_types = {o.op for o in proj.all_ops()}
        for expected in (
            Opcode.LABEL.value,
            Opcode.BG.value,
            Opcode.CHARA.value,
            Opcode.BGM.value,
            Opcode.STOP_BGM.value,
            Opcode.SE.value,
            Opcode.SET_VAR.value,
            Opcode.SAY.value,
            Opcode.WAIT.value,
            Opcode.IF.value,
            Opcode.CHOICE.value,
            Opcode.CALL.value,
            Opcode.RETURN.value,
            Opcode.TRANS.value,
            Opcode.UNKNOWN.value,
        ):
            self.assertIn(expected, op_types, f"Missing NScripter opcode {expected}")

        unknown_cmds = {u.args["command"] for u in proj.unknown_ops}
        self.assertIn("custom_ns_fx", unknown_cmds)

    @unittest.skipUnless(os.path.isfile(NARCISSU_NSCRIPT), "Narcissu nscript.dat not present")
    def test_real_narcissu_nscript_dat_to_renpy_and_krkr(self) -> None:
        proj = parse_nscripter_file(NARCISSU_NSCRIPT)
        self.assertEqual(proj.source_engine, "nscripter")
        self.assertEqual(proj.resolution, (800, 600))
        self.assertIn("Ｎａｒｃｉｓｓｕ", proj.title)

        summary = proj.summary()
        self.assertGreater(summary["total_ops"], 1000)
        self.assertGreater(summary["op_counts"].get("LABEL", 0), 20)
        self.assertGreater(summary["op_counts"].get("BG", 0), 10)
        self.assertGreater(summary["op_counts"].get("SAY", 0), 500)
        self.assertGreater(summary["op_counts"].get("SET_VAR", 0), 50)
        self.assertGreater(summary["op_counts"].get("IF", 0), 20)
        self.assertGreater(summary["unknown_op_count"], 0)

        with tempfile.TemporaryDirectory() as tmp:
            renpy_dir = os.path.join(tmp, "narcissu_renpy")
            rpy_res = emit_renpy_project(proj, renpy_dir)
            self.assertTrue(os.path.isfile(rpy_res["options_rpy"]))
            self.assertTrue(os.path.isfile(rpy_res["script_rpy"]))
            self.assertTrue(os.path.isfile(rpy_res["ir_report"]))
            self.assertGreater(os.path.getsize(rpy_res["script_rpy"]), 10000)

            krkr_dir = os.path.join(tmp, "narcissu_krkr")
            krkr_res = emit_krkr_project(proj, krkr_dir)
            self.assertTrue(os.path.isfile(krkr_res["startup_tjs"]))
            self.assertTrue(os.path.isfile(krkr_res["first_ks"]))
            self.assertTrue(os.path.isfile(krkr_res["ir_report"]))
            self.assertEqual(len(krkr_res["scene_files"]), 1)
            self.assertGreater(os.path.getsize(krkr_res["scene_files"][0]), 10000)


class TestAIRuleEngine(unittest.TestCase):
    def test_rule_persistence_and_apply(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rules_path = os.path.join(tmp, "custom_rules.json")
            lib = RuleLibrary(rules_path=rules_path)
            lib.upsert(
                CustomRule(
                    source_engine="kag3",
                    unknown_command="my_custom_shake",
                    target_op="TRANS",
                    arg_map={"method": "shake", "time": "duration"},
                    notes="Screen shake macro",
                )
            )
            lib.save()

            # Reload from disk
            lib2 = RuleLibrary(rules_path=rules_path)
            rule = lib2.get("kag3", "my_custom_shake")
            self.assertIsNotNone(rule)
            assert rule is not None
            self.assertEqual(rule.target_op, "TRANS")
            self.assertEqual(rule.arg_map["time"], "duration")

            # Apply to parsed KAG project
            proj = parse_kag_texts({"first.ks": SAMPLE_KAG_SCRIPT})
            self.assertEqual(len(proj.unknown_ops), 1)
            resolved = apply_rules_to_project(proj, rules_path=rules_path)
            self.assertEqual(resolved, 1)
            self.assertEqual(len(proj.unknown_ops), 0)

    def test_mocked_llm_analysis_and_persistence(self) -> None:
        proj = parse_kag_texts({"first.ks": SAMPLE_KAG_SCRIPT})

        class _FakeHTTPResponse:
            def __init__(self, body_obj: dict) -> None:
                self._buf = io.BytesIO(json.dumps(body_obj).encode("utf-8"))

            def read(self) -> bytes:
                return self._buf.read()

            def __enter__(self) -> "_FakeHTTPResponse":
                return self

            def __exit__(self, *args: object) -> None:
                return None

        seen_requests: list[tuple[str, bytes | None]] = []

        def fake_urlopen(req, timeout=15.0):
            url = req.full_url
            seen_requests.append((url, req.data))
            if url.endswith("/v1/models"):
                return _FakeHTTPResponse({"data": [{"id": "qwen2.5-coder-7b"}]})
            if url.endswith("/v1/chat/completions"):
                llm_json = {
                    "rules": {
                        "my_custom_shake": {
                            "target_op": "TRANS",
                            "arg_map": {"method": "shake", "time": "duration"},
                            "notes": "Custom KAG camera shake macro",
                        }
                    }
                }
                return _FakeHTTPResponse(
                    {
                        "choices": [
                            {
                                "message": {
                                    "content": f"```json\n{json.dumps(llm_json)}\n```"
                                }
                            }
                        ]
                    }
                )
            raise AssertionError(f"Unexpected URL: {url}")

        with tempfile.TemporaryDirectory() as tmp:
            rules_path = os.path.join(tmp, "custom_rules.json")
            with patch("urllib.request.urlopen", side_effect=fake_urlopen):
                result = analyze_unknown_ops_with_llm(
                    proj.unknown_ops,
                    endpoint="http://127.0.0.1:1234",
                    timeout=5.0,
                    source_engine="kag3",
                    rules_path=rules_path,
                )

            self.assertTrue(result["ok"])
            self.assertEqual(result["model"], "qwen2.5-coder-7b")
            self.assertIn("kag3::my_custom_shake", result["added_rules"])
            self.assertTrue(os.path.isfile(rules_path))

            # Confirm strictly text-only payload (no image_url / base64)
            self.assertEqual(len(seen_requests), 2)
            chat_body = seen_requests[1][1].decode("utf-8")
            self.assertNotIn("image_url", chat_body)
            self.assertIn("my_custom_shake", chat_body)

            # Confirm persisted rule resolves unknown op on a fresh project
            proj2 = parse_kag_texts({"first.ks": SAMPLE_KAG_SCRIPT})
            resolved = apply_rules_to_project(proj2, rules_path=rules_path)
            self.assertEqual(resolved, 1)

    def test_offline_graceful_failure(self) -> None:
        proj = parse_kag_texts({"first.ks": SAMPLE_KAG_SCRIPT})
        with tempfile.TemporaryDirectory() as tmp:
            rules_path = os.path.join(tmp, "custom_rules.json")
            with patch(
                "urllib.request.urlopen",
                side_effect=urllib.error.URLError("Connection refused"),
            ):
                result = analyze_unknown_ops_with_llm(
                    proj.unknown_ops,
                    endpoint="http://127.0.0.1:1234",
                    timeout=2.0,
                    source_engine="kag3",
                    rules_path=rules_path,
                )
            self.assertFalse(result["ok"])
            self.assertIn("unavailable", result["error"].lower())


if __name__ == "__main__":
    unittest.main()
