from __future__ import annotations

import hashlib
import json
import struct
import sys
import tempfile
import threading
import time
import unittest
import urllib.request
import zipfile
from pathlib import Path
from unittest.mock import patch

from galaapk.detector import GameInfo
from galaapk.errors import PorterError
from galaapk.pipeline import AnalysisResult, ConversionConfig, analyze_game, run_conversion
from galaapk.smart_recommend import FORMAT_PILL_LABELS, compute_smart_plan
from galaapk.web_ui import start_web_server
from galaapk.hiraku_apk import APK_METADATA
from galaapk.pipeline import DEFAULT_TEMPLATE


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


class ArtemisTargetsTest(unittest.TestCase):
    def test_native_simple_mode_exposes_hiraku_apk(self) -> None:
        try:
            import tkinter as tk
        except ImportError:
            self.skipTest("Tk is unavailable")
        from gui_app import create_app

        try:
            root = tk.Tk()
        except tk.TclError:
            self.skipTest("Tk display is unavailable")
        root.withdraw()
        old_sys_hook, old_thread_hook = sys.excepthook, threading.excepthook
        try:
            _, app = create_app(root)
            analysis = AnalysisResult(
                game_info=GameInfo(root_dir="artemis", name="Artemis Test", engine="Artemis", total_size=0),
                recommended_mode="apk",
            )
            app._apply_analysis_result(analysis)
            self.assertEqual(app._simple_format_keys, ["apk"])
            self.assertEqual(app.current_plan.selected_mode, "apk")
            self.assertEqual(str(app.btn_simple_build["state"]), "normal")
            with patch.object(app, "start_conversion") as start:
                app.btn_simple_build.invoke()
                start.assert_called_once_with(output_mode="apk")
        finally:
            sys.excepthook, threading.excepthook = old_sys_hook, old_thread_hook
            root.destroy()

    @unittest.skipUnless(Path(DEFAULT_TEMPLATE).is_file(), "Hiraku Android template required")
    def test_web_directory_import_starts_recognition_and_exports_locally(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "game"
            source.mkdir()
            (source / "script.ast").write_text(
                'ast={block_00000={{"text"},text={ja={{"Local export"}}}}}', encoding="utf-8",
            )
            with (
                patch("galaapk.web_ui._open_native_dialog", return_value=str(source)) as picker,
                patch("galaapk.web_ui.probe_connected_devices") as probe,
                patch("galaapk.web_ui.deploy_apk_to_device") as deploy,
            ):
                server, _, url = start_web_server()
                try:
                    def request(path, data=None):
                        if data is None:
                            req = url + path
                        else:
                            req = urllib.request.Request(
                                url + path, data=json.dumps(data).encode(),
                                headers={"Content-Type": "application/json"},
                            )
                        with urllib.request.urlopen(req, timeout=5) as response:
                            return json.load(response)

                    def wait_for_result():
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            state = request("api/state")
                            if not state["busy"]:
                                self.assertIsNone(state["diagnostic"])
                                return state
                            time.sleep(0.05)
                        self.fail("Local operation timed out")

                    chosen = request("api/browse", {"kind": "dir", "analyze": True})
                    self.assertTrue(chosen["analysis_started"])
                    picker.assert_called_once_with("dir", "")
                    state = wait_for_result()
                    self.assertEqual(state["analysis"]["engine"], "Artemis")
                    self.assertEqual(state["plan"]["selected_mode"], "apk")
                    apk = root / "local.apk"
                    self.assertTrue(request("api/convert", {
                        "game_dir": chosen["path"], "output_path": str(apk),
                    })["ok"])
                    self.assertEqual(wait_for_result()["last_conversion"]["mode"], "apk")
                    with zipfile.ZipFile(apk) as archive:
                        self.assertIn("AndroidManifest.xml", archive.namelist())
                        self.assertIn(b"Local export", archive.read("assets/main.hdp"))
                        self.assertEqual(json.loads(archive.read(APK_METADATA))["source_engine"], "Artemis")
                    probe.assert_not_called()
                    deploy.assert_not_called()
                finally:
                    server.shutdown()
                    server.server_close()

    def test_artemis_patch_dialogue_goes_to_hiraku_apk(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "original"
            source.mkdir()
            _write_pfs(source / "root.pfs", {
                "script/a.ast": b'ast={block_00000={{"text"},text={ja={{"Base"}}}}}',
                "sound/bgm/intro.ogg": b"Synthetic archive payload" * 3500,
            }, encrypted=True)
            _write_pfs(source / "root.pfs.021", {
                "script/a.ast": (
                    'ast={{{"bgm",file="intro"},{"text"},lang="lang_00000"},'
                    'text={[1]={ja={{"Patched dialogue"}}}}}'
                ).encode("utf-8"),
            })
            analysis = analyze_game(str(source))
            self.assertEqual(analysis.game_info.engine, "Artemis")
            plan = compute_smart_plan(analysis)
            self.assertEqual(dict(plan.quick_formats), FORMAT_PILL_LABELS)
            self.assertEqual(plan.recommended_mode, "apk")
            with self.assertRaises(PorterError):
                run_conversion(ConversionConfig(game_dir=str(source), output_mode="ons"))
            if not Path(DEFAULT_TEMPLATE).is_file():
                self.skipTest("Hiraku Android template required")
            result = run_conversion(ConversionConfig(game_dir=str(source), output_path=str(root / "converted.apk")))
            with zipfile.ZipFile(result.output_path) as apk:
                hdp = apk.read("assets/main.hdp")
                self.assertIn(b"Patched dialogue", hdp)
                self.assertNotIn(b"Base", hdp)
                preview = json.loads(apk.read(APK_METADATA))["preview"]
                self.assertEqual(preview["dialogue_lines"], 1)
