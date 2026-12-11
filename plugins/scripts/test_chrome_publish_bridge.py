#!/usr/bin/env python3
"""Unit and integration tests for CollieCut's chrome_draft_publisher bridge."""

from __future__ import annotations

import io
import json
import os
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

SCRIPTS_DIR = Path(__file__).resolve().parent
PLUGINS_DIR = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import chrome_publish_bridge as bridge  # noqa: E402


def _no_proxy_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _http_request(
    url: str,
    *,
    method: str = "GET",
    body: bytes | None = None,
    headers: dict[str, str] | None = None,
    timeout: float = 5.0,
) -> tuple[int, dict[str, str], bytes]:
    req = urllib.request.Request(url, data=body, method=method, headers=headers or {})
    opener = _no_proxy_opener()
    try:
        with opener.open(req, timeout=timeout) as resp:
            return resp.status, dict(resp.headers.items()), resp.read()
    except urllib.error.HTTPError as err:
        try:
            return err.code, dict(err.headers.items()), err.read()
        finally:
            err.close()


def _wait_pid_exit(pid: int, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        except PermissionError:
            return False
        time.sleep(0.05)
    return False


def _create_sample_publish_kit(root: Path) -> tuple[Path, bytes, dict[str, bytes]]:
    video_bytes = b"\x00\x00\x00\x18ftypmp42" + (b"COLLIECUT_VIDEO_DATA" * 4096)
    covers_bytes = {
        "9:16": b"\x89PNG\r\n\x1a\n" + b"COVER_9x16_BYTES" * 128,
        "3:4": b"\x89PNG\r\n\x1a\n" + b"COVER_3x4_BYTES" * 128,
        "16:9": b"\xff\xd8\xff\xe0" + b"COVER_16x9_BYTES" * 128,
    }
    video_path = root / "final_成片.mp4"
    video_path.write_bytes(video_bytes)

    covers_dir = root / "covers"
    covers_dir.mkdir(parents=True, exist_ok=True)
    cover_paths = {
        "9:16": covers_dir / "cover_9x16.png",
        "3:4": covers_dir / "cover_3x4.png",
        "16:9": covers_dir / "cover_16x9.jpg",
    }
    for ratio, path in cover_paths.items():
        path.write_bytes(covers_bytes[ratio])

    manifest = {
        "schema_version": "1.0",
        "title": "Test Video <script>alert(1)</script>",
        "project_dir": str(root),
        "video": {
            "path": str(video_path),
            "width": 1080,
            "height": 1920,
            "duration_sec": 32.5,
            "size_bytes": len(video_bytes),
        },
        "covers": {ratio: str(path) for ratio, path in cover_paths.items()},
        "compliance": {
            "passed": True,
            "errors": [],
            "warnings": ["Check AI disclosure toggle"],
        },
        "platforms": {
            "douyin": {
                "enabled": True,
                "title": "抖音测试标题",
                "description": "抖音简介内容",
                "tags": ["测试", "CollieCut"],
                "cover_ratio": "9:16",
                "secondary_cover_ratio": "3:4",
                "category": None,
                "declared_ai": True,
                "original": True,
                "checklist": ["勾选 AI 创作声明"],
            },
            "xiaohongshu": {
                "enabled": True,
                "title": "小红书测试标题",
                "description": "小红书正文内容",
                "tags": ["生活记录", "剪辑"],
                "cover_ratio": "3:4",
                "secondary_cover_ratio": None,
                "category": None,
                "declared_ai": False,
                "original": True,
                "checklist": ["选择封面"],
            },
            "bilibili": {
                "enabled": False,
                "title": "B站未启用标题",
                "description": "B站简介",
                "tags": ["Vlog"],
                "cover_ratio": "16:9",
                "secondary_cover_ratio": None,
                "category": "生活",
                "declared_ai": False,
                "original": True,
                "checklist": [],
            },
        },
    }
    manifest_path = root / "publish.json"
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    return manifest_path, video_bytes, covers_bytes


class TestBridgeServerEndpoints(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="colliecut_bridge_test_")
        self.root = Path(self._tmp.name)
        self.manifest_path, self.video_bytes, self.covers_bytes = _create_sample_publish_kit(
            self.root
        )
        self.token = "test-secret-token-1234567890"
        self.server, self.state = bridge.create_bridge_server(
            manifest_path=self.manifest_path,
            platforms=["douyin", "xiaohongshu"],
            token=self.token,
            port=0,
            idle_timeout=60.0,
        )
        self.port = self.server.server_address[1]
        self.base_url = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3.0)
        self._tmp.cleanup()

    def test_security_rejects_missing_or_wrong_token(self) -> None:
        cases = [
            ("GET", "/launch", None),
            ("GET", "/launch?token=wrong", None),
            ("GET", "/session", None),
            ("GET", "/session?token=wrong", None),
            ("GET", "/file/video", None),
            ("GET", "/file/video?token=wrong", None),
            ("GET", "/file/cover/9:16", None),
            ("GET", "/file/cover/9:16?token=wrong", None),
            ("GET", "/file/cover/9x16?token=wrong", None),
            ("POST", "/handshake", b"{}"),
            ("POST", "/handshake?token=wrong", b"{}"),
            ("POST", "/status", json.dumps({"platform": "douyin", "state": "running"}).encode()),
            (
                "POST",
                "/status?token=wrong",
                json.dumps({"platform": "douyin", "state": "running"}).encode(),
            ),
            ("GET", "/status", None),
            ("GET", "/status?token=wrong", None),
            ("POST", "/shutdown", b"{}"),
            ("POST", "/shutdown?token=wrong", b"{}"),
        ]
        for method, path, body in cases:
            with self.subTest(method=method, path=path):
                status, _, _ = _http_request(
                    f"{self.base_url}{path}",
                    method=method,
                    body=body,
                    headers={"Content-Type": "application/json"} if body is not None else {},
                )
                self.assertEqual(status, 403, f"expected 403 for {method} {path}, got {status}")

    def test_security_rejects_path_traversal_and_unlisted_cover(self) -> None:
        bad_paths = [
            f"/file/cover/../../etc/passwd?token={self.token}",
            f"/file/cover/..%2F..%2Fetc%2Fpasswd?token={self.token}",
            f"/file/cover/..\\..\\etc\\passwd?token={self.token}",
            f"/file/cover/unknown?token={self.token}",
            f"/file/cover/4:3?token={self.token}",
            f"/file/cover/?token={self.token}",
        ]
        for path in bad_paths:
            with self.subTest(path=path):
                status, _, _ = _http_request(f"{self.base_url}{path}")
                self.assertIn(status, (403, 404), f"expected 403/404 for {path}, got {status}")

    def test_session_video_and_cover_streaming_with_valid_token(self) -> None:
        # 1. GET /launch includes meta tag, setup instructions, escaped title, copy fallback
        status, headers, html_bytes = _http_request(f"{self.base_url}/launch?token={self.token}")
        self.assertEqual(status, 200)
        html_text = html_bytes.decode("utf-8")
        self.assertIn(
            f'<meta name="colliecut-bridge" data-port="{self.port}" data-token="{self.token}">',
            html_text,
        )
        self.assertNotIn("<script>alert(1)</script>", html_text)
        self.assertIn("&lt;script&gt;alert(1)&lt;/script&gt;", html_text)
        self.assertIn("chrome_draft_publisher_ext", html_text)
        self.assertIn("抖音测试标题", html_text)
        self.assertIn("结束本次会话", html_text)

        # 2. GET /session returns pinned contract JSON + CORS for chrome-extension origin
        ext_origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop"
        status, headers, raw = _http_request(
            f"{self.base_url}/session?token={self.token}",
            headers={"Origin": ext_origin},
        )
        self.assertEqual(status, 200)
        lower_headers = {k.lower(): v for k, v in headers.items()}
        self.assertEqual(lower_headers.get("access-control-allow-origin"), ext_origin)
        session = json.loads(raw.decode("utf-8"))
        self.assertEqual(session["platforms_queued"], ["douyin", "xiaohongshu"])
        self.assertEqual(session["manifest"]["schema_version"], "1.0")
        self.assertEqual(
            session["files"]["video_url"],
            f"{self.base_url}/file/video?token={self.token}",
        )
        self.assertEqual(session["files"]["video_filename"], "final_成片.mp4")
        self.assertEqual(session["files"]["video_size_bytes"], len(self.video_bytes))
        self.assertEqual(
            session["files"]["covers"]["9:16"],
            f"{self.base_url}/file/cover/9x16?token={self.token}",
        )
        self.assertEqual(
            session["files"]["covers"]["3:4"],
            f"{self.base_url}/file/cover/3x4?token={self.token}",
        )
        self.assertEqual(
            session["files"]["covers"]["16:9"],
            f"{self.base_url}/file/cover/16x9?token={self.token}",
        )

        # 3. OPTIONS preflight succeeds for chrome-extension and 127.0.0.1, rejects evil origin
        status, opt_headers, _ = _http_request(
            f"{self.base_url}/status?token={self.token}",
            method="OPTIONS",
            headers={"Origin": ext_origin},
        )
        self.assertEqual(status, 204)
        opt_lower = {k.lower(): v for k, v in opt_headers.items()}
        self.assertEqual(opt_lower.get("access-control-allow-origin"), ext_origin)
        self.assertIn("POST", opt_lower.get("access-control-allow-methods", ""))
        self.assertIn("Content-Type", opt_lower.get("access-control-allow-headers", ""))

        evil_status, evil_headers, _ = _http_request(
            f"{self.base_url}/session?token={self.token}",
            headers={"Origin": "https://evil.example.com"},
        )
        self.assertEqual(evil_status, 200)
        evil_lower = {k.lower(): v for k, v in evil_headers.items()}
        self.assertNotIn("access-control-allow-origin", evil_lower)

        evil_opt_status, _, _ = _http_request(
            f"{self.base_url}/status?token={self.token}",
            method="OPTIONS",
            headers={"Origin": "https://evil.example.com"},
        )
        self.assertEqual(evil_opt_status, 403)

        local_origin = f"http://127.0.0.1:{self.port}"
        local_opt_status, local_opt_headers, _ = _http_request(
            f"{self.base_url}/status?token={self.token}",
            method="OPTIONS",
            headers={"Origin": local_origin},
        )
        self.assertEqual(local_opt_status, 204)
        local_opt_lower = {k.lower(): v for k, v in local_opt_headers.items()}
        self.assertEqual(local_opt_lower.get("access-control-allow-origin"), local_origin)

        # 4. Stream video bytes exactly
        status, vid_headers, vid_data = _http_request(
            session["files"]["video_url"],
            headers={"Origin": ext_origin},
        )
        self.assertEqual(status, 200)
        vid_lower = {k.lower(): v for k, v in vid_headers.items()}
        self.assertEqual(vid_lower.get("content-type"), "video/mp4")
        self.assertEqual(int(vid_lower.get("content-length", "0")), len(self.video_bytes))
        self.assertTrue(vid_lower.get("x-filename"))
        self.assertEqual(vid_data, self.video_bytes)

        # 5. Stream covers via BOTH `x` and `:` (and URL-encoded `%3A`) forms
        for ratio, expected in self.covers_bytes.items():
            x_ratio = ratio.replace(":", "x")
            enc_ratio = urllib.parse.quote(ratio, safe="")
            for variant in (ratio, x_ratio, enc_ratio):
                with self.subTest(ratio_variant=variant):
                    c_status, c_headers, c_data = _http_request(
                        f"{self.base_url}/file/cover/{variant}?token={self.token}"
                    )
                    self.assertEqual(c_status, 200)
                    self.assertEqual(c_data, expected)
                    c_lower = {k.lower(): v for k, v in c_headers.items()}
                    self.assertTrue(c_lower.get("content-type", "").startswith("image/"))

        # 6. POST /handshake and POST /status reflected in GET /status
        hs_status, _, hs_raw = _http_request(
            f"{self.base_url}/handshake?token={self.token}",
            method="POST",
            body=json.dumps({"extension_version": "1.0.0"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(hs_status, 200)
        self.assertEqual(json.loads(hs_raw.decode("utf-8"))["status"], "session_accepted")

        st_payload = {
            "platform": "douyin",
            "state": "draft_ready",
            "steps": ["uploaded_video", "filled_title", "selected_cover"],
            "detail": "草稿已就绪，请人工确认发布",
        }
        up_status, _, _ = _http_request(
            f"{self.base_url}/status?token={self.token}",
            method="POST",
            body=json.dumps(st_payload, ensure_ascii=False).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(up_status, 200)

        get_status, _, get_raw = _http_request(f"{self.base_url}/status?token={self.token}")
        self.assertEqual(get_status, 200)
        status_doc = json.loads(get_raw.decode("utf-8"))
        self.assertTrue(status_doc["handshake_received"])
        self.assertEqual(status_doc["platforms"]["douyin"]["state"], "draft_ready")
        self.assertEqual(
            status_doc["platforms"]["douyin"]["steps"],
            ["uploaded_video", "filled_title", "selected_cover"],
        )
        self.assertEqual(
            status_doc["platforms"]["douyin"]["detail"],
            "草稿已就绪，请人工确认发布",
        )

    def test_launch_handles_null_numeric_video_fields(self) -> None:
        self.state.manifest["video"]["duration_sec"] = None
        self.state.manifest["video"]["size_bytes"] = None
        self.state.manifest["video"]["width"] = None
        self.state.manifest["video"]["height"] = None
        status, _, html_bytes = _http_request(f"{self.base_url}/launch?token={self.token}")
        self.assertEqual(status, 200)
        html_text = html_bytes.decode("utf-8")
        self.assertIn("0.0s", html_text)
        self.assertIn("?×?", html_text)


class TestLauncherAndLifecycle(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="colliecut_launcher_test_")
        self.root = Path(self._tmp.name)
        self.manifest_path, _, _ = _create_sample_publish_kit(self.root)
        self.spawned_pids: list[int] = []

    def tearDown(self) -> None:
        for pid in self.spawned_pids:
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
        self._tmp.cleanup()

    def test_launcher_handshake_exits_quickly_with_json_and_keeps_bridge_alive(self) -> None:
        script = SCRIPTS_DIR / "chrome_publish_bridge.py"
        ready_hint_file = self.root / "bridge_info.json"

        # Spawn launcher in --no-browser --handshake-timeout 3 mode and capture stdout
        proc = subprocess.Popen(
            [
                sys.executable,
                str(script),
                "--manifest",
                str(self.manifest_path),
                "--platforms",
                "douyin,xiaohongshu",
                "--no-browser",
                "--handshake-timeout",
                "3",
                "--idle-timeout",
                "60",
                "--launch-info-file",
                str(ready_hint_file),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        try:
            # Wait until detached daemon is ready and launcher has recorded launch_url
            deadline = time.monotonic() + 2.5
            launch_info = None
            while time.monotonic() < deadline:
                if ready_hint_file.is_file():
                    try:
                        launch_info = json.loads(ready_hint_file.read_text(encoding="utf-8"))
                        break
                    except json.JSONDecodeError:
                        pass
                time.sleep(0.05)

            self.assertIsNotNone(launch_info, "launcher did not start bridge in time")
            assert launch_info is not None
            self.spawned_pids.append(int(launch_info["bridge_pid"]))

            parsed = urllib.parse.urlparse(launch_info["launch_url"])
            token = urllib.parse.parse_qs(parsed.query)["token"][0]
            port = parsed.port

            # Simulate Chrome extension calling POST /handshake
            t0 = time.monotonic()
            hs_status, _, _ = _http_request(
                f"http://127.0.0.1:{port}/handshake?token={token}",
                method="POST",
                body=b"{}",
                headers={"Content-Type": "application/json"},
            )
            self.assertEqual(hs_status, 200)

            stdout, stderr = proc.communicate(timeout=2.5)
            elapsed = time.monotonic() - t0
            self.assertLess(elapsed, 2.5, f"launcher took too long after handshake: {elapsed:.2f}s")
            self.assertEqual(proc.returncode, 0, f"launcher failed: stderr={stderr}")

            lines = [line.strip() for line in stdout.splitlines() if line.strip()]
            self.assertEqual(len(lines), 1, f"expected single JSON line on stdout, got: {stdout!r}")
            report = json.loads(lines[0])
            self.assertEqual(report["status"], "session_accepted")
            self.assertEqual(report["port"], port)
            self.assertEqual(report["bridge_pid"], launch_info["bridge_pid"])
            self.assertEqual(report["platforms_queued"], ["douyin", "xiaohongshu"])
            self.assertTrue(report["launch_url"].startswith(f"http://127.0.0.1:{port}/launch?token="))

            # Bridge must remain reachable after launcher exited
            sess_status, _, sess_raw = _http_request(
                f"http://127.0.0.1:{port}/session?token={token}"
            )
            self.assertEqual(sess_status, 200)
            self.assertEqual(
                json.loads(sess_raw.decode("utf-8"))["platforms_queued"],
                ["douyin", "xiaohongshu"],
            )

            # POST /shutdown terminates the bridge daemon cleanly
            shut_status, _, _ = _http_request(
                f"http://127.0.0.1:{port}/shutdown?token={token}",
                method="POST",
                body=b"{}",
                headers={"Content-Type": "application/json"},
            )
            self.assertEqual(shut_status, 200)
            self.assertTrue(
                _wait_pid_exit(int(report["bridge_pid"]), timeout=5.0),
                f"bridge pid {report['bridge_pid']} did not exit after /shutdown",
            )
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
            if proc.stdout:
                proc.stdout.close()
            if proc.stderr:
                proc.stderr.close()

    def test_launcher_timeout_returns_waiting_extension_and_idle_watchdog_exits(self) -> None:
        script = SCRIPTS_DIR / "chrome_publish_bridge.py"
        result = subprocess.run(
            [
                sys.executable,
                str(script),
                "--manifest",
                str(self.manifest_path),
                "--no-browser",
                "--handshake-timeout",
                "0.3",
                "--idle-timeout",
                "0.6",
            ],
            capture_output=True,
            text=True,
            timeout=5.0,
            check=False,
        )
        self.assertEqual(result.returncode, 0, f"stderr={result.stderr}")
        lines = [line.strip() for line in result.stdout.splitlines() if line.strip()]
        self.assertEqual(len(lines), 1)
        report = json.loads(lines[0])
        self.spawned_pids.append(int(report["bridge_pid"]))
        self.assertEqual(report["status"], "launched_waiting_extension")
        # Default platforms when --platforms omitted: enabled platforms only (douyin, xiaohongshu)
        self.assertEqual(report["platforms_queued"], ["douyin", "xiaohongshu"])

        # Idle watchdog should cleanly terminate the bridge after idle_timeout
        self.assertTrue(
            _wait_pid_exit(int(report["bridge_pid"]), timeout=4.0),
            f"bridge pid {report['bridge_pid']} did not exit on idle timeout",
        )

    def test_launcher_missing_manifest_exits_nonzero_with_failed_json(self) -> None:
        script = SCRIPTS_DIR / "chrome_publish_bridge.py"
        result = subprocess.run(
            [
                sys.executable,
                str(script),
                "--manifest",
                str(self.root / "nonexistent_publish.json"),
                "--no-browser",
            ],
            capture_output=True,
            text=True,
            timeout=5.0,
            check=False,
        )
        self.assertNotEqual(result.returncode, 0)
        lines = [line.strip() for line in result.stdout.splitlines() if line.strip()]
        self.assertEqual(len(lines), 1)
        report = json.loads(lines[0])
        self.assertEqual(report["status"], "failed")
        self.assertIn("message", report)

    def test_private_ready_dir_token_handoff_no_cli_token_and_cleanup(self) -> None:
        captured_cmd: list[str] = []
        observed_ready_dir: list[Path] = []
        observed_ready_file_mode: list[int] = []
        observed_ready_dir_mode: list[int] = []

        class _FakeProc:
            pid = 42424

            def poll(self) -> int | None:
                return None

            def terminate(self) -> None:
                pass

            def wait(self, timeout: float | None = None) -> int:
                return 0

        def _fake_popen(cmd: list[str], **_kwargs: object) -> _FakeProc:
            captured_cmd.extend(cmd)
            ready_idx = cmd.index("--ready-file") + 1
            ready_path = Path(cmd[ready_idx])
            ready_dir = ready_path.parent
            observed_ready_dir.append(ready_dir)
            if os.name == "posix":
                observed_ready_dir_mode.append(stat.S_IMODE(ready_dir.stat().st_mode))
            bridge._atomic_write_json(
                ready_path,
                {
                    "port": 45678,
                    "token": "daemon-generated-secret-token",
                    "pid": 42424,
                    "platforms_queued": ["douyin"],
                },
            )
            if os.name == "posix":
                observed_ready_file_mode.append(stat.S_IMODE(ready_path.stat().st_mode))
            return _FakeProc()

        args = bridge.build_arg_parser().parse_args(
            [
                "--manifest",
                str(self.manifest_path),
                "--platforms",
                "douyin",
                "--no-browser",
                "--handshake-timeout",
                "0.2",
            ]
        )
        buf = io.StringIO()
        with (
            mock.patch.object(bridge.subprocess, "Popen", side_effect=_fake_popen),
            mock.patch.object(
                bridge,
                "_poll_loopback_status",
                return_value={"handshake_received": True, "shutdown_requested": False},
            ),
            redirect_stdout(buf),
        ):
            rc = bridge.run_launcher_mode(args)

        self.assertEqual(rc, 0)
        self.assertNotIn("--token", captured_cmd)
        self.assertFalse(
            any("daemon-generated-secret-token" in part for part in captured_cmd),
            f"token must not appear in daemon argv: {captured_cmd}",
        )
        self.assertEqual(len(observed_ready_dir), 1)
        if os.name == "posix":
            self.assertEqual(observed_ready_dir_mode, [0o700])
            self.assertEqual(observed_ready_file_mode, [0o600])
        self.assertFalse(
            observed_ready_dir[0].exists(),
            f"private ready dir was not cleaned up: {observed_ready_dir[0]}",
        )
        report = json.loads(buf.getvalue().strip())
        self.assertEqual(report["status"], "session_accepted")
        self.assertIn("token=daemon-generated-secret-token", report["launch_url"])

    def test_launcher_terminates_daemon_on_ready_timeout(self) -> None:
        terminated = []

        class _HangingProc:
            pid = 51515

            def poll(self) -> int | None:
                return None

            def terminate(self) -> None:
                terminated.append("terminate")

            def wait(self, timeout: float | None = None) -> int:
                return 0

        args = bridge.build_arg_parser().parse_args(
            [
                "--manifest",
                str(self.manifest_path),
                "--platforms",
                "douyin",
                "--no-browser",
            ]
        )
        buf = io.StringIO()
        with (
            mock.patch.object(bridge, "DAEMON_READY_TIMEOUT_SEC", 0.15),
            mock.patch.object(bridge.subprocess, "Popen", return_value=_HangingProc()),
            redirect_stdout(buf),
        ):
            rc = bridge.run_launcher_mode(args)

        self.assertEqual(rc, 1)
        self.assertEqual(terminated, ["terminate"])
        report = json.loads(buf.getvalue().strip())
        self.assertEqual(report["status"], "failed")
        self.assertIn("failed to start", report["message"])

    def test_launcher_reports_failed_when_daemon_shuts_down_before_handshake(self) -> None:
        script = SCRIPTS_DIR / "chrome_publish_bridge.py"
        ready_hint_file = self.root / "shutdown_before_hs.json"

        proc = subprocess.Popen(
            [
                sys.executable,
                str(script),
                "--manifest",
                str(self.manifest_path),
                "--platforms",
                "douyin",
                "--no-browser",
                "--handshake-timeout",
                "5",
                "--idle-timeout",
                "60",
                "--launch-info-file",
                str(ready_hint_file),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            deadline = time.monotonic() + 2.5
            launch_info = None
            while time.monotonic() < deadline:
                if ready_hint_file.is_file():
                    try:
                        launch_info = json.loads(ready_hint_file.read_text(encoding="utf-8"))
                        break
                    except json.JSONDecodeError:
                        pass
                time.sleep(0.05)

            self.assertIsNotNone(launch_info, "launcher did not start bridge in time")
            assert launch_info is not None
            self.spawned_pids.append(int(launch_info["bridge_pid"]))

            parsed = urllib.parse.urlparse(launch_info["launch_url"])
            token = urllib.parse.parse_qs(parsed.query)["token"][0]
            port = parsed.port

            t0 = time.monotonic()
            shut_status, _, _ = _http_request(
                f"http://127.0.0.1:{port}/shutdown?token={token}",
                method="POST",
                body=b"{}",
                headers={"Content-Type": "application/json"},
            )
            self.assertEqual(shut_status, 200)

            stdout, stderr = proc.communicate(timeout=3.0)
            elapsed = time.monotonic() - t0
            self.assertLess(elapsed, 2.5, f"launcher waited too long after daemon shutdown: {elapsed:.2f}s")
            self.assertEqual(proc.returncode, 1, f"expected rc=1 on premature shutdown, stderr={stderr}")
            lines = [line.strip() for line in stdout.splitlines() if line.strip()]
            self.assertEqual(len(lines), 1)
            report = json.loads(lines[0])
            self.assertEqual(report["status"], "failed")
            self.assertIn("message", report)
            self.assertTrue(_wait_pid_exit(int(launch_info["bridge_pid"]), timeout=4.0))
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
            if proc.stdout:
                proc.stdout.close()
            if proc.stderr:
                proc.stderr.close()


class TestChromeCommandBuilderAndManifest(unittest.TestCase):
    def test_chrome_command_builder_prefers_chrome_and_profile(self) -> None:
        url = "http://127.0.0.1:43210/launch?token=abc"

        mac_with_profile = bridge.build_browser_launch_cmd(url, "darwin", "Profile 2")
        self.assertEqual(
            mac_with_profile,
            ["open", "-a", "Google Chrome", "--args", "--profile-directory=Profile 2", url],
        )

        mac_no_profile = bridge.build_browser_launch_cmd(url, "darwin", "")
        self.assertEqual(mac_no_profile, ["open", "-a", "Google Chrome", url])

        win_with_profile = bridge.build_browser_launch_cmd(url, "win32", "Work")
        self.assertIn("--profile-directory=Work", win_with_profile)
        self.assertEqual(win_with_profile[-1], url)
        self.assertTrue(
            any("chrome" in part.lower() for part in win_with_profile),
            f"expected chrome in Windows command: {win_with_profile}",
        )

        win_no_profile = bridge.build_browser_launch_cmd(url, "win32", "")
        self.assertFalse(any("--profile-directory" in part for part in win_no_profile))
        self.assertEqual(win_no_profile[-1], url)

        linux_with_profile = bridge.build_browser_launch_cmd(url, "linux", "Default")
        self.assertEqual(
            linux_with_profile,
            ["google-chrome", "--profile-directory=Default", url],
        )

        linux_no_profile = bridge.build_browser_launch_cmd(url, "linux", "")
        self.assertEqual(linux_no_profile, ["google-chrome", url])

    def test_open_in_chrome_macos_profile_prefers_direct_binary_and_falls_back(self) -> None:
        url = "http://127.0.0.1:43210/launch?token=abc"

        # Case 1: macOS with profile & Chrome binary present -> direct Chrome binary Popen
        with (
            mock.patch.object(bridge.sys, "platform", "darwin"),
            mock.patch.object(bridge.os.path, "isfile", return_value=True),
            mock.patch.object(bridge.subprocess, "Popen") as mock_popen,
            mock.patch.object(bridge.subprocess, "run") as mock_run,
            mock.patch.object(bridge.webbrowser, "open") as mock_web,
        ):
            ok = bridge.open_in_chrome(url, "Profile 2")
            self.assertTrue(ok)
            mock_popen.assert_called_once()
            self.assertEqual(
                mock_popen.call_args[0][0],
                [bridge.MACOS_CHROME_BIN, "--profile-directory=Profile 2", url],
            )
            mock_run.assert_not_called()
            mock_web.assert_not_called()

        # Case 2: macOS with profile & binary absent, `open` times out -> falls back to webbrowser
        with (
            mock.patch.object(bridge.sys, "platform", "darwin"),
            mock.patch.object(bridge.os.path, "isfile", return_value=False),
            mock.patch.object(
                bridge.subprocess,
                "run",
                side_effect=subprocess.TimeoutExpired(cmd="open", timeout=10.0),
            ) as mock_run,
            mock.patch.object(bridge.webbrowser, "open", return_value=True) as mock_web,
        ):
            ok = bridge.open_in_chrome(url, "Profile 2")
            self.assertTrue(ok)
            mock_run.assert_called_once()
            self.assertEqual(mock_run.call_args[0][0], ["open", "-a", "Google Chrome", url])
            mock_web.assert_called_once_with(url)

    def test_open_in_chrome_windows_cmd_failure_and_timeout_fall_back_to_webbrowser(self) -> None:
        url = "http://127.0.0.1:43210/launch?token=abc"

        # Non-zero exit from `cmd /c start "" chrome ...` triggers webbrowser.open fallback
        with (
            mock.patch.object(bridge.sys, "platform", "win32"),
            mock.patch.object(
                bridge,
                "build_browser_launch_cmd",
                return_value=["cmd", "/c", "start", "", "chrome", url],
            ),
            mock.patch.object(
                bridge.subprocess,
                "run",
                return_value=subprocess.CompletedProcess(args=["cmd"], returncode=1),
            ) as mock_run,
            mock.patch.object(bridge.webbrowser, "open", return_value=True) as mock_web,
        ):
            ok = bridge.open_in_chrome(url, "")
            self.assertTrue(ok)
            mock_run.assert_called_once()
            mock_web.assert_called_once_with(url)

        # TimeoutExpired from `cmd /c start` also triggers webbrowser.open fallback
        with (
            mock.patch.object(bridge.sys, "platform", "win32"),
            mock.patch.object(
                bridge,
                "build_browser_launch_cmd",
                return_value=["cmd", "/c", "start", "", "chrome", url],
            ),
            mock.patch.object(
                bridge.subprocess,
                "run",
                side_effect=subprocess.TimeoutExpired(cmd="cmd", timeout=10.0),
            ),
            mock.patch.object(bridge.webbrowser, "open", return_value=True) as mock_web,
        ):
            ok = bridge.open_in_chrome(url, "")
            self.assertTrue(ok)
            mock_web.assert_called_once_with(url)

    def test_plugin_manifest_json_matches_colliecut_contract(self) -> None:
        manifest_path = PLUGINS_DIR / "chrome_draft_publisher.json"
        self.assertTrue(manifest_path.is_file(), f"missing {manifest_path}")
        doc = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertEqual(doc["id"], "chrome_draft_publisher")
        self.assertEqual(doc["category"], "publish")
        self.assertEqual(doc["runtime"], "local_cli")
        self.assertFalse(doc["requires_api_key"])
        self.assertEqual(doc["transport"]["kind"], "cli")
        self.assertEqual(doc["transport"]["command"], "python3")
        self.assertEqual(
            doc["transport"]["args"],
            [
                "{{plugin_dir}}/scripts/chrome_publish_bridge.py",
                "--manifest",
                "{{publish_manifest}}",
                "--platforms",
                "{{platforms}}",
                "--chrome-profile",
                "{{chrome_profile}}",
            ],
        )

    def test_render_launch_html_handles_null_numeric_fields_and_script_escaping(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colliecut_launch_null_") as tmp_str:
            root = Path(tmp_str)
            missing_video = root / "missing.mp4"
            manifest = {
                "schema_version": "1.0",
                "title": "Null Fields </script><img onerror=1>",
                "project_dir": str(root),
                "video": {
                    "path": str(missing_video),
                    "width": None,
                    "height": None,
                    "duration_sec": None,
                    "size_bytes": None,
                },
                "covers": {},
                "platforms": {
                    "douyin": {
                        "enabled": True,
                        "title": "测试标题",
                        "description": "测试简介",
                        "tags": [],
                        "cover_ratio": "9:16",
                    }
                },
            }
            state = bridge.BridgeState(
                manifest_path=root / "publish.json",
                manifest=manifest,
                platforms_queued=["douyin"],
                video_path=missing_video,
                canonical_covers={},
                cover_lookup={},
                token="tok123",
                port=43210,
                idle_timeout=60.0,
                extension_dir=root / "ext",
            )
            rendered = bridge.render_launch_html(state)
            self.assertIn("0.0s", rendered)
            self.assertIn("0.0 MB", rendered)
            self.assertIn("?×?", rendered)

            escaped_json = bridge._safe_json_for_script({"x": "</script><!--"})
            self.assertNotIn("<", escaped_json)
            self.assertIn("\\u003c/script>", escaped_json)
            self.assertEqual(json.loads(escaped_json), {"x": "</script><!--"})

    def test_cors_origin_fullmatch_rejects_spoofed_prefixes(self) -> None:
        self.assertTrue(bridge._is_allowed_cors_origin("http://127.0.0.1"))
        self.assertTrue(bridge._is_allowed_cors_origin("http://127.0.0.1:43210"))
        self.assertTrue(
            bridge._is_allowed_cors_origin("chrome-extension://abcdefghijklmnopabcdefghijklmnop")
        )
        self.assertFalse(bridge._is_allowed_cors_origin("http://127.0.0.1:8080.evil.com"))
        self.assertFalse(bridge._is_allowed_cors_origin("http://127.0.0.1.evil.com"))
        self.assertFalse(bridge._is_allowed_cors_origin("chrome-extension://not32chars"))
        self.assertFalse(
            bridge._is_allowed_cors_origin(
                "chrome-extension://abcdefghijklmnopabcdefghijklmnop/extra"
            )
        )
        self.assertFalse(bridge._is_allowed_cors_origin("https://evil.example.com"))
        self.assertFalse(bridge._is_allowed_cors_origin(None))


if __name__ == "__main__":
    unittest.main()
