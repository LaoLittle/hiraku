"""Unit tests for galaapk.image_gatekeeper."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List

from galaapk.image_gatekeeper import (
    DEFAULT_ENDPOINT,
    compute_sha256,
    discover_model_id,
    evaluate_image,
)


_PNG_1X1_A = (
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01"
    b"\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDATx\x9cc\xf8\x0f\x00"
    b"\x00\x01\x01\x00\x05\x18\xd8N\x00\x00\x00\x00IEND\xaeB`\x82"
)
_PNG_1X1_B = (
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01"
    b"\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDATx\x9cc\xf8\xff\xff"
    b"\x3f\x00\x05\xfe\x02\xfe\xa7\x35\x81\x84\x00\x00\x00\x00IEND\xaeB`\x82"
)


class _MockVisionServer:
    def __init__(self, responses: List[Dict[str, Any]]) -> None:
        self.responses = list(responses)
        self.chat_calls = 0
        self.model_calls = 0
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

            def _send(self, code: int, obj: Dict[str, Any]) -> None:
                raw = json.dumps(obj).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self) -> None:  # noqa: N802
                if self.path == "/v1/models":
                    outer.model_calls += 1
                    self._send(
                        200,
                        {
                            "object": "list",
                            "data": [
                                {"id": "text-only-model"},
                                {"id": "qwen2.5-vl-7b-instruct"},
                            ],
                        },
                    )
                    return
                self._send(404, {"error": "not found"})

            def do_POST(self) -> None:  # noqa: N802
                if self.path == "/v1/chat/completions":
                    length = int(self.headers.get("Content-Length", "0"))
                    _body = self.rfile.read(length)
                    idx = min(outer.chat_calls, len(outer.responses) - 1)
                    outer.chat_calls += 1
                    verdict = outer.responses[idx]
                    self._send(
                        200,
                        {
                            "id": "chatcmpl-test",
                            "choices": [
                                {
                                    "index": 0,
                                    "message": {
                                        "role": "assistant",
                                        "content": json.dumps(verdict),
                                    },
                                }
                            ],
                        },
                    )
                    return
                self._send(404, {"error": "not found"})

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._httpd.server_address[1]}"

    def __enter__(self) -> "_MockVisionServer":
        self._thread.start()
        return self

    def __exit__(self, *_args: Any) -> None:
        self._httpd.shutdown()
        self._httpd.server_close()
        self._thread.join(timeout=3.0)


class TestImageGatekeeper(unittest.TestCase):
    def test_sha256_cache_hit_and_invalidation(self) -> None:
        responses = [
            {
                "safe": True,
                "technical_summary": "Landscape 2712x1220 title screen with crisp buttons.",
            },
            {
                "safe": True,
                "technical_summary": "Landscape dialogue box with readable Japanese text.",
            },
        ]
        with tempfile.TemporaryDirectory() as tmp, _MockVisionServer(responses) as srv:
            img_path = os.path.join(tmp, "shot.png")
            cache_path = os.path.join(tmp, "cache.json")
            with open(img_path, "wb") as f:
                f.write(_PNG_1X1_A)

            # First call -> cache miss -> queries mock LLM (auto-discovers VL model)
            r1 = evaluate_image(img_path, endpoint=srv.base_url, cache_path=cache_path)
            self.assertTrue(r1["safe"])
            self.assertFalse(r1["cached"])
            self.assertEqual(r1["sha256"], compute_sha256(img_path))
            self.assertIn("title screen", r1["technical_summary"])
            self.assertEqual(srv.chat_calls, 1)

            # Second call with identical file -> cache hit -> NO new LLM call
            r2 = evaluate_image(img_path, endpoint=srv.base_url, cache_path=cache_path)
            self.assertTrue(r2["safe"])
            self.assertTrue(r2["cached"])
            self.assertEqual(r2["sha256"], r1["sha256"])
            self.assertEqual(srv.chat_calls, 1)

            # Modify file bytes -> new SHA-256 -> cache miss -> re-queries LLM
            with open(img_path, "wb") as f:
                f.write(_PNG_1X1_B)
            r3 = evaluate_image(img_path, endpoint=srv.base_url, cache_path=cache_path)
            self.assertTrue(r3["safe"])
            self.assertFalse(r3["cached"])
            self.assertNotEqual(r3["sha256"], r1["sha256"])
            self.assertIn("dialogue box", r3["technical_summary"])
            self.assertEqual(srv.chat_calls, 2)

    def test_unsafe_image_cli_never_echoes_path(self) -> None:
        responses = [
            {
                "safe": False,
                "technical_summary": "Landscape scene with bottom dialogue box and clear CJK text.",
            }
        ]
        with tempfile.TemporaryDirectory() as tmp, _MockVisionServer(responses) as srv:
            secret_filename = "secret_cg_999.png"
            img_path = os.path.join(tmp, secret_filename)
            cache_path = os.path.join(tmp, "cache.json")
            with open(img_path, "wb") as f:
                f.write(_PNG_1X1_A)

            proc = subprocess.run(
                [
                    sys.executable,
                    "-m",
                    "galaapk.image_gatekeeper",
                    img_path,
                    "--endpoint",
                    srv.base_url,
                    "--cache-path",
                    cache_path,
                ],
                capture_output=True,
                text=True,
                encoding="utf-8",
                cwd=os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                timeout=15,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            self.assertNotIn(secret_filename, proc.stdout)
            self.assertNotIn(img_path, proc.stdout)

            data = json.loads(proc.stdout)
            self.assertFalse(data["safe"])
            self.assertFalse(data["cached"])
            self.assertIn("do NOT read", data["note"])
            self.assertIn("dialogue box", data["technical_summary"])

    def test_unreachable_endpoint_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            img_path = os.path.join(tmp, "shot.png")
            cache_path = os.path.join(tmp, "cache.json")
            with open(img_path, "wb") as f:
                f.write(_PNG_1X1_A)

            # Port 1 is closed; must fail closed without caching
            res = evaluate_image(
                img_path,
                endpoint="http://127.0.0.1:1",
                cache_path=cache_path,
                timeout=1.0,
            )
            self.assertFalse(res["safe"])
            self.assertFalse(res["cached"])
            self.assertFalse(os.path.exists(cache_path))

    def test_live_local_models_probe_nonfatal(self) -> None:
        model_id, all_models, err = discover_model_id(
            endpoint=DEFAULT_ENDPOINT, timeout=2.0
        )
        # Either local LM Studio is running (model_id is str) or not running (err is str)
        self.assertTrue((model_id is not None and len(all_models) >= 1) or err is not None)


if __name__ == "__main__":
    unittest.main()
