"""Zero-dependency HTTP crash/error report server with SQLite + JSON storage.

Run standalone:
    python -m galaapk.crash_server --host 127.0.0.1 --port 18765

Or embed in-process from the desktop GUI:
    srv = CrashReportServer(port=18765)
    url = srv.start()
    ...
    srv.stop()
"""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import sqlite3
import threading
import uuid
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Callable, Dict, Iterator, List, Optional
from urllib.parse import parse_qs, urlparse


DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 18765
MAX_BODY_BYTES = 5 * 1024 * 1024  # 5 MiB guard


def default_storage_dir() -> str:
    """Return default crash_reports directory at repo root (g:\\Galaapk\\crash_reports)."""
    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    return os.path.join(repo_root, "crash_reports")


class CrashReportStore:
    """Thread-safe SQLite + JSON file storage for crash and error reports."""

    def __init__(self, storage_dir: Optional[str] = None) -> None:
        self.storage_dir = os.path.abspath(storage_dir or default_storage_dir())
        self.reports_dir = os.path.join(self.storage_dir, "reports")
        self.db_path = os.path.join(self.storage_dir, "reports.db")
        self._lock = threading.Lock()
        os.makedirs(self.reports_dir, exist_ok=True)
        self._init_db()

    @contextlib.contextmanager
    def _connect(self) -> Iterator[sqlite3.Connection]:
        conn = sqlite3.connect(self.db_path, timeout=10.0)
        conn.row_factory = sqlite3.Row
        try:
            with conn:
                yield conn
        finally:
            conn.close()

    def _init_db(self) -> None:
        with self._lock:
            with self._connect() as conn:
                conn.execute(
                    """
                    CREATE TABLE IF NOT EXISTS reports (
                        report_id TEXT PRIMARY KEY,
                        received_at TEXT NOT NULL,
                        source TEXT NOT NULL,
                        error_code TEXT NOT NULL,
                        title TEXT NOT NULL,
                        reason TEXT NOT NULL,
                        game_name TEXT NOT NULL,
                        device_model TEXT NOT NULL,
                        remote_addr TEXT NOT NULL,
                        json_path TEXT NOT NULL
                    )
                    """
                )
                conn.execute(
                    "CREATE INDEX IF NOT EXISTS idx_reports_received_at ON reports(received_at DESC)"
                )

    def save_report(
        self, payload: Dict[str, Any], remote_addr: str = ""
    ) -> Dict[str, Any]:
        """Persist a report JSON file and index its summary in SQLite."""
        raw_id = str(payload.get("report_id") or "").strip()
        # Sanitize report_id for safe filename usage
        safe_id = "".join(c for c in raw_id if c.isalnum() or c in ("-", "_"))[:48]
        if not safe_id:
            safe_id = uuid.uuid4().hex[:16]

        received_at = datetime.now(timezone.utc).isoformat()
        record = dict(payload)
        record["report_id"] = safe_id
        record.setdefault("received_at", received_at)
        record.setdefault("remote_addr", remote_addr)

        # Extract normalized summary fields (compatible with both PC porter and Android APK payloads)
        err = record.get("error") if isinstance(record.get("error"), dict) else {}
        source = str(record.get("source") or "unknown")
        error_code = str(
            err.get("code")
            or record.get("error_code")
            or record.get("code")
            or "UNKNOWN"
        )
        title = str(
            err.get("title")
            or record.get("title")
            or record.get("message")
            or "Crash Report"
        )[:200]
        reason = str(
            err.get("reason")
            or record.get("reason")
            or record.get("message")
            or ""
        )[:500]

        game_info = record.get("game_info")
        game_name = ""
        if isinstance(game_info, dict):
            game_name = str(game_info.get("name") or "")
        elif isinstance(record.get("game_name"), str):
            game_name = record["game_name"]

        device_info = record.get("device_info")
        device_model = ""
        if isinstance(device_info, dict):
            device_model = str(device_info.get("model") or "")
        elif isinstance(record.get("device_model"), str):
            device_model = record["device_model"]

        json_path = os.path.join(self.reports_dir, f"{safe_id}.json")
        with self._lock:
            # Avoid overwriting an existing different report if ID collided
            if os.path.exists(json_path) and not raw_id:
                safe_id = uuid.uuid4().hex[:16]
                record["report_id"] = safe_id
                json_path = os.path.join(self.reports_dir, f"{safe_id}.json")

            with open(json_path, "w", encoding="utf-8") as f:
                json.dump(record, f, ensure_ascii=False, indent=2)

            with self._connect() as conn:
                conn.execute(
                    """
                    INSERT OR REPLACE INTO reports (
                        report_id, received_at, source, error_code, title,
                        reason, game_name, device_model, remote_addr, json_path
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        safe_id,
                        received_at,
                        source,
                        error_code,
                        title,
                        reason,
                        game_name,
                        device_model,
                        remote_addr,
                        json_path,
                    ),
                )

        return {
            "report_id": safe_id,
            "received_at": received_at,
            "source": source,
            "error_code": error_code,
            "title": title,
            "reason": reason,
            "game_name": game_name,
            "device_model": device_model,
            "json_path": json_path,
        }

    def list_reports(self, limit: int = 50) -> List[Dict[str, Any]]:
        limit = max(1, min(int(limit), 500))
        with self._lock:
            with self._connect() as conn:
                rows = conn.execute(
                    """
                    SELECT report_id, received_at, source, error_code, title,
                           reason, game_name, device_model, remote_addr, json_path
                    FROM reports
                    ORDER BY received_at DESC
                    LIMIT ?
                    """,
                    (limit,),
                ).fetchall()
        return [dict(r) for r in rows]

    def get_report(self, report_id: str) -> Optional[Dict[str, Any]]:
        safe_id = "".join(c for c in report_id if c.isalnum() or c in ("-", "_"))[:48]
        if not safe_id:
            return None
        json_path = os.path.join(self.reports_dir, f"{safe_id}.json")
        if not os.path.isfile(json_path):
            return None
        with open(json_path, "r", encoding="utf-8") as f:
            return json.load(f)

    def count_reports(self) -> int:
        with self._lock:
            with self._connect() as conn:
                row = conn.execute("SELECT COUNT(*) AS c FROM reports").fetchone()
        return int(row["c"]) if row else 0


class _CrashHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(
        self,
        server_address: tuple[str, int],
        store: CrashReportStore,
        on_report: Optional[Callable[[Dict[str, Any]], None]] = None,
    ) -> None:
        self.store = store
        self.on_report = on_report
        super().__init__(server_address, _CrashRequestHandler)


class _CrashRequestHandler(BaseHTTPRequestHandler):
    server: _CrashHTTPServer  # type: ignore[assignment]

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
        # Silence default stderr logging so embedded GUI usage stays clean.
        return

    def _send_json(self, status: int, body: Dict[str, Any]) -> None:
        raw = json.dumps(body, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type")
        self.end_headers()
        self.wfile.write(raw)

    def do_OPTIONS(self) -> None:  # noqa: N802
        self.send_response(204)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type")
        self.end_headers()

    def do_GET(self) -> None:  # noqa: N802
        parsed = urlparse(self.path)
        path = parsed.path.rstrip("/") or "/"

        if path == "/health":
            self._send_json(
                200,
                {
                    "status": "ok",
                    "report_count": self.server.store.count_reports(),
                },
            )
            return

        if path == "/api/reports":
            qs = parse_qs(parsed.query)
            try:
                limit = int(qs.get("limit", ["50"])[0])
            except ValueError:
                limit = 50
            reports = self.server.store.list_reports(limit=limit)
            self._send_json(
                200,
                {
                    "ok": True,
                    "count": len(reports),
                    "reports": reports,
                },
            )
            return

        if path.startswith("/api/reports/"):
            report_id = path[len("/api/reports/") :]
            data = self.server.store.get_report(report_id)
            if data is None:
                self._send_json(404, {"ok": False, "error": "Report not found"})
            else:
                self._send_json(200, {"ok": True, "report": data})
            return

        self._send_json(404, {"ok": False, "error": f"Unknown endpoint: {path}"})

    def do_POST(self) -> None:  # noqa: N802
        parsed = urlparse(self.path)
        path = parsed.path.rstrip("/") or "/"

        if path != "/api/report":
            self._send_json(404, {"ok": False, "error": f"Unknown endpoint: {path}"})
            return

        try:
            content_len = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            self._send_json(400, {"ok": False, "error": "Invalid Content-Length"})
            return

        if content_len <= 0:
            self._send_json(400, {"ok": False, "error": "Empty request body"})
            return
        if content_len > MAX_BODY_BYTES:
            self._send_json(413, {"ok": False, "error": "Payload exceeds 5 MiB limit"})
            return

        raw = self.rfile.read(content_len)
        try:
            payload = json.loads(raw.decode("utf-8"))
        except Exception as exc:
            self._send_json(400, {"ok": False, "error": f"Invalid JSON: {exc}"})
            return

        if not isinstance(payload, dict):
            self._send_json(400, {"ok": False, "error": "JSON body must be an object"})
            return

        remote_addr = self.client_address[0] if self.client_address else ""
        try:
            summary = self.server.store.save_report(payload, remote_addr=remote_addr)
        except Exception as exc:
            self._send_json(500, {"ok": False, "error": f"Failed to store report: {exc}"})
            return

        if self.server.on_report is not None:
            try:
                self.server.on_report(summary)
            except Exception:
                pass

        self._send_json(
            200,
            {
                "ok": True,
                "report_id": summary["report_id"],
                "received_at": summary["received_at"],
            },
        )


class CrashReportServer:
    """Lifecycle wrapper for running the crash report HTTP server in-process or standalone."""

    def __init__(
        self,
        host: str = DEFAULT_HOST,
        port: int = DEFAULT_PORT,
        storage_dir: Optional[str] = None,
        on_report: Optional[Callable[[Dict[str, Any]], None]] = None,
    ) -> None:
        self.host = host
        self.port = port
        self.store = CrashReportStore(storage_dir=storage_dir)
        self.on_report = on_report
        self._httpd: Optional[_CrashHTTPServer] = None
        self._thread: Optional[threading.Thread] = None
        self._lock = threading.Lock()

    @property
    def is_running(self) -> bool:
        return self._httpd is not None and (
            self._thread is None or self._thread.is_alive()
        )

    @property
    def actual_port(self) -> int:
        if self._httpd is not None:
            return int(self._httpd.server_address[1])
        return self.port

    @property
    def base_url(self) -> str:
        host = "127.0.0.1" if self.host == "0.0.0.0" else self.host
        return f"http://{host}:{self.actual_port}"

    @property
    def storage_dir(self) -> str:
        return self.store.storage_dir

    def start(self, background: bool = True) -> str:
        """Start the HTTP server. When background=True, serves in a daemon thread."""
        with self._lock:
            if self._httpd is not None:
                return self.base_url
            self._httpd = _CrashHTTPServer(
                (self.host, self.port),
                store=self.store,
                on_report=self.on_report,
            )
            if background:
                self._thread = threading.Thread(
                    target=self._httpd.serve_forever,
                    kwargs={"poll_interval": 0.25},
                    name="galaapk-crash-server",
                    daemon=True,
                )
                self._thread.start()
                return self.base_url

        # Foreground mode
        assert self._httpd is not None
        try:
            self._httpd.serve_forever(poll_interval=0.5)
        finally:
            self.stop()
        return self.base_url

    def stop(self) -> None:
        """Gracefully stop the HTTP server and release its socket."""
        with self._lock:
            httpd = self._httpd
            thread = self._thread
            self._httpd = None
            self._thread = None

        if httpd is not None:
            try:
                httpd.shutdown()
            except Exception:
                pass
            try:
                httpd.server_close()
            except Exception:
                pass
        if thread is not None and thread.is_alive():
            thread.join(timeout=3.0)

    def list_reports(self, limit: int = 50) -> List[Dict[str, Any]]:
        return self.store.list_reports(limit=limit)

    def get_report(self, report_id: str) -> Optional[Dict[str, Any]]:
        return self.store.get_report(report_id)

    def __enter__(self) -> "CrashReportServer":
        self.start(background=True)
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        self.stop()


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Galaapk Crash Report HTTP Server")
    parser.add_argument("--host", default=DEFAULT_HOST, help=f"Bind host (default: {DEFAULT_HOST})")
    parser.add_argument("--port", type=int, default=DEFAULT_PORT, help=f"Bind port (default: {DEFAULT_PORT})")
    parser.add_argument(
        "--storage",
        default=None,
        help="Directory to store reports.db and JSON reports (default: g:\\Galaapk\\crash_reports)",
    )
    args = parser.parse_args(argv)

    server = CrashReportServer(host=args.host, port=args.port, storage_dir=args.storage)
    print(f"[crash_server] Listening on http://{args.host}:{args.port}")
    print(f"[crash_server] Storage dir : {server.storage_dir}")
    print("[crash_server] Press Ctrl+C to stop.")
    try:
        server.start(background=False)
    except KeyboardInterrupt:
        print("\n[crash_server] Shutting down...")
        server.stop()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
