#!/usr/bin/env python3
"""Integrity, MV3 permission, static safety invariant, and --setup-publish sync tests
for the native CollieCut MV3 Chrome Draft Publisher extension.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
PLUGINS_DIR = REPO_ROOT / "plugins"
EXT_DIR = PLUGINS_DIR / "chrome_draft_publisher_ext"
MANIFEST_PATH = EXT_DIR / "manifest.json"

EXPECTED_PERMISSIONS = {"tabs", "scripting", "storage", "clipboardWrite"}
EXPECTED_HOST_PERMISSIONS = {
    "http://127.0.0.1/*",
    "https://creator.douyin.com/*",
    "https://creator.xiaohongshu.com/*",
    "https://channels.weixin.qq.com/*",
    "https://member.bilibili.com/*",
}
EXPECTED_EXTENSION_FILES = (
    "manifest.json",
    "background.js",
    "launch_bridge.js",
    "hud.js",
    "hud.css",
    "adapters/common.js",
    "adapters/douyin.js",
    "adapters/xiaohongshu.js",
)


def _strip_js_comments(source: str) -> str:
    """Remove // line comments and /* ... */ block comments while preserving strings."""
    out: list[str] = []
    i = 0
    n = len(source)
    in_quote: str | None = None
    while i < n:
        ch = source[i]
        nxt = source[i + 1] if i + 1 < n else ""
        if in_quote:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(nxt)
                i += 2
                continue
            if ch == in_quote:
                in_quote = None
            i += 1
            continue
        if ch in ("'", '"', "`"):
            in_quote = ch
            out.append(ch)
            i += 1
            continue
        if ch == "/" and nxt == "/":
            i += 2
            while i < n and source[i] != "\n":
                i += 1
            continue
        if ch == "/" and nxt == "*":
            i += 2
            while i + 1 < n and not (source[i] == "*" and source[i + 1] == "/"):
                i += 1
            i += 2
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _build_cargo_env(plugins_dir: Path) -> dict[str, str]:
    env = dict(os.environ)
    env["COLLIECUT_PLUGINS_DIR"] = str(plugins_dir)
    ffmpeg_prefix = Path("/opt/homebrew/opt/ffmpeg@8")
    if ffmpeg_prefix.is_dir():
        env.setdefault("FFMPEG_DIR", str(ffmpeg_prefix))
        pkgconfig = str(ffmpeg_prefix / "lib" / "pkgconfig")
        existing_pc = env.get("PKG_CONFIG_PATH", "")
        if pkgconfig not in existing_pc.split(":"):
            env["PKG_CONFIG_PATH"] = f"{pkgconfig}:{existing_pc}" if existing_pc else pkgconfig
    return env


def _locate_colliecut_binary() -> Path | None:
    candidates = [
        REPO_ROOT / "target" / "debug" / "colliecut",
        REPO_ROOT / "target" / "release" / "colliecut",
    ]
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    return None


class ChromeExtensionIntegrityTests(unittest.TestCase):
    def test_manifest_is_valid_mv3_with_minimal_permissions(self) -> None:
        self.assertTrue(
            MANIFEST_PATH.is_file(),
            f"MV3 manifest.json missing at {MANIFEST_PATH}",
        )
        manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
        self.assertEqual(manifest.get("manifest_version"), 3)
        self.assertTrue(manifest.get("name"))
        self.assertTrue(manifest.get("version"))

        permissions = manifest.get("permissions")
        self.assertIsInstance(permissions, list)
        self.assertEqual(
            set(permissions),
            EXPECTED_PERMISSIONS,
            f"permissions must be minimal exact set {EXPECTED_PERMISSIONS}, got {permissions}",
        )

        host_permissions = manifest.get("host_permissions")
        self.assertIsInstance(host_permissions, list)
        self.assertEqual(
            set(host_permissions),
            EXPECTED_HOST_PERMISSIONS,
            f"host_permissions must only contain loopback + 4 creator studio domains, got {host_permissions}",
        )

        bg = manifest.get("background")
        self.assertIsInstance(bg, dict)
        self.assertEqual(bg.get("service_worker"), "background.js")

        content_scripts = manifest.get("content_scripts")
        self.assertIsInstance(content_scripts, list)
        by_match: dict[str, dict] = {}
        for cs in content_scripts:
            for pattern in cs.get("matches", []):
                by_match[pattern] = cs

        self.assertIn("http://127.0.0.1/*", by_match)
        self.assertIn("launch_bridge.js", by_match["http://127.0.0.1/*"].get("js", []))

        self.assertIn("https://creator.douyin.com/*", by_match)
        douyin_cs = by_match["https://creator.douyin.com/*"]
        self.assertIn("hud.css", douyin_cs.get("css", []))
        self.assertEqual(
            douyin_cs.get("js"),
            ["hud.js", "adapters/common.js", "adapters/douyin.js"],
        )

        self.assertIn("https://creator.xiaohongshu.com/*", by_match)
        xhs_cs = by_match["https://creator.xiaohongshu.com/*"]
        self.assertIn("hud.css", xhs_cs.get("css", []))
        self.assertEqual(
            xhs_cs.get("js"),
            ["hud.js", "adapters/common.js", "adapters/xiaohongshu.js"],
        )

        war_list = manifest.get("web_accessible_resources")
        self.assertIsInstance(war_list, list)
        self.assertTrue(
            any("hud.css" in entry.get("resources", []) for entry in war_list),
            "hud.css must be exposed in web_accessible_resources for Shadow DOM loading",
        )

    def test_all_referenced_files_exist_and_pass_syntax_check(self) -> None:
        self.assertTrue(MANIFEST_PATH.is_file(), f"manifest missing at {MANIFEST_PATH}")
        manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))

        referenced: set[str] = set()
        sw = manifest.get("background", {}).get("service_worker")
        if sw:
            referenced.add(sw)
        for cs in manifest.get("content_scripts", []):
            referenced.update(cs.get("js", []))
            referenced.update(cs.get("css", []))
        for war in manifest.get("web_accessible_resources", []):
            referenced.update(war.get("resources", []))

        for rel in EXPECTED_EXTENSION_FILES:
            path = EXT_DIR / rel
            self.assertTrue(path.is_file(), f"expected extension file missing: {path}")

        for rel in sorted(referenced):
            path = EXT_DIR / rel
            self.assertTrue(path.is_file(), f"manifest-referenced file missing: {path}")

        js_files = sorted(EXT_DIR.rglob("*.js"))
        self.assertGreaterEqual(len(js_files), 6, "expected all MV3 JS files to exist")

        node_bin = shutil.which("node")
        for js_path in js_files:
            content = js_path.read_text(encoding="utf-8")
            # Zero npm/bundler dependencies check
            self.assertNotRegex(
                content,
                r"\brequire\s*\(",
                f"{js_path.name} must be pure browser JS with no CommonJS require()",
            )
            self.assertNotRegex(
                content,
                r"^\s*import\s+.+\s+from\s+['\"]",
                f"{js_path.name} must not use bundled ES module imports",
            )
            if node_bin:
                proc = subprocess.run(
                    [node_bin, "--check", str(js_path)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(
                    proc.returncode,
                    0,
                    f"node --check failed for {js_path}:\n{proc.stderr}",
                )

    def test_hard_safety_invariant_never_auto_clicks_publish(self) -> None:
        """HARD SAFETY INVARIANT: adapters/*.js and background.js must NEVER
        query or click any final Publish / Submit / 发表 / 立即发布 button.
        """
        target_files = [EXT_DIR / "background.js"] + sorted((EXT_DIR / "adapters").glob("*.js"))
        self.assertGreaterEqual(
            len(target_files),
            4,
            "expected background.js and adapters/*.js to exist",
        )

        forbidden_code_patterns = [
            (r"\.\s*submit\s*\(", "calling .submit() is forbidden"),
            (r"\.\s*requestSubmit\s*\(", "calling .requestSubmit() is forbidden"),
            (
                r"""['"][^'"]*(?:立即发布|确认发布|发布作品|发布笔记|一键发布|发表|submit-btn|publish-btn|type\s*=\s*['"]?submit)[^'"]*['"]""",
                "querying final publish/submit button selectors or labels is forbidden",
            ),
            (
                r"(?:publish|submit|fabu|send|post)[A-Za-z0-9_$]*\s*(?:\?\.)?\s*\.\s*click\s*\(",
                "clicking a publish/submit element is forbidden",
            ),
            (
                r"querySelector(?:All)?\s*\([^)]*(?:publish|submit|发布|发表)[^)]*\)\s*(?:\?\.)?\s*\.\s*click\s*\(",
                "querying and clicking a publish/submit button is forbidden",
            ),
        ]

        # Also disallow any raw `.click()` in adapters/*.js and background.js except
        # synthetic anchor download links (`a.click()` / `link.click()`) in common.js.
        click_re = re.compile(r"([A-Za-z0-9_$.)\]]+)\s*(?:\?\.)?\s*\.\s*click\s*\(")

        for js_path in target_files:
            self.assertTrue(js_path.is_file(), f"missing file: {js_path}")
            stripped = _strip_js_comments(js_path.read_text(encoding="utf-8"))

            for pattern, reason in forbidden_code_patterns:
                match = re.search(pattern, stripped, flags=re.IGNORECASE)
                self.assertIsNone(
                    match,
                    f"HARD SAFETY VIOLATION in {js_path.relative_to(EXT_DIR)}: {reason} "
                    f"(matched: {match.group(0) if match else ''})",
                )

            for m in click_re.finditer(stripped):
                receiver = m.group(1).strip()
                allowed_download_click = js_path.name == "common.js" and receiver in (
                    "downloadAnchor",
                    "anchor",
                    "link",
                )
                self.assertTrue(
                    allowed_download_click,
                    f"HARD SAFETY VIOLATION in {js_path.relative_to(EXT_DIR)}: "
                    f"unexpected .click() on '{receiver}' — adapters/background must never click studio publish/action buttons",
                )

        # HUD must always display the explicit manual-publish reminder
        hud_source = (EXT_DIR / "hud.js").read_text(encoding="utf-8")
        self.assertIn("核对无误后请手动点击页面「发布」按钮", hud_source)

    def test_protocol_hud_and_streaming_contracts(self) -> None:
        bg_src = (EXT_DIR / "background.js").read_text(encoding="utf-8")
        launch_src = (EXT_DIR / "launch_bridge.js").read_text(encoding="utf-8")
        hud_src = (EXT_DIR / "hud.js").read_text(encoding="utf-8")
        common_src = (EXT_DIR / "adapters" / "common.js").read_text(encoding="utf-8")
        douyin_src = (EXT_DIR / "adapters" / "douyin.js").read_text(encoding="utf-8")
        xhs_src = (EXT_DIR / "adapters" / "xiaohongshu.js").read_text(encoding="utf-8")

        all_src = "\n".join([bg_src, launch_src, hud_src, common_src, douyin_src, xhs_src])

        for msg_type in (
            "START_SESSION",
            "PLATFORM_JOB",
            "REPORT_STATUS",
            "FETCH_BRIDGE_FILE",
            "RETRY_PREFILL",
        ):
            self.assertIn(msg_type, all_src, f"missing protocol message type {msg_type}")

        # launch_bridge.js reads the bridge meta tag
        self.assertIn('meta[name="colliecut-bridge"]', launch_src)
        self.assertIn("data-port", launch_src)
        self.assertIn("data-token", launch_src)

        # background.js integrates bridge endpoints, session storage, and chunked port streaming
        for token in ("/session", "/handshake", "/status", "chrome.storage.session", "onConnect"):
            self.assertIn(token, bg_src, f"background.js missing {token}")
        self.assertIn("https://creator.douyin.com/creator-micro/content/upload", bg_src)
        self.assertIn(
            "https://creator.xiaohongshu.com/publish/publish?from=menu&target=video",
            bg_src,
        )

        # common.js utilities + chunked stream client
        for symbol in (
            "waitForSelector",
            "injectFileToInput",
            "setFrameworkInputValue",
            "isLoginRedirect",
            "DataTransfer",
            "chrome.runtime.connect",
        ):
            self.assertIn(symbol, common_src, f"adapters/common.js missing {symbol}")

        # HUD Shadow DOM isolation & required fallback UI controls
        self.assertIn("attachShadow", hud_src)
        for label in (
            "登录后点此继续预填",
            "复制标题",
            "复制正文+标签",
            "复制标签",
            "重新自动预填",
            "下载当前封面",
            "核对无误后请手动点击页面「发布」按钮",
        ):
            self.assertIn(label, hud_src, f"hud.js missing required UI text: {label}")

        # Platform adapters report expected contract states
        for state in ("login_required", "prefilling", "ready_for_review", "partial_fallback"):
            self.assertIn(state, douyin_src, f"douyin.js missing state {state}")
            self.assertIn(state, xhs_src, f"xiaohongshu.js missing state {state}")

    def test_session_lifecycle_scoped_css_and_concurrency_guards(self) -> None:
        bg_src = (EXT_DIR / "background.js").read_text(encoding="utf-8")
        launch_src = (EXT_DIR / "launch_bridge.js").read_text(encoding="utf-8")
        hud_css = (EXT_DIR / "hud.css").read_text(encoding="utf-8")
        hud_src = (EXT_DIR / "hud.js").read_text(encoding="utf-8")
        douyin_src = (EXT_DIR / "adapters" / "douyin.js").read_text(encoding="utf-8")
        xhs_src = (EXT_DIR / "adapters" / "xiaohongshu.js").read_text(encoding="utf-8")

        # 1. Session TTL expiry + END_SESSION cleanup + guarded tab adoption
        self.assertIn("SESSION_TTL_MS", bg_src)
        self.assertIn("isSessionExpired", bg_src)
        self.assertIn("chrome.storage.session.remove", bg_src)
        self.assertIn('"END_SESSION"', bg_src)
        self.assertIn('"END_SESSION"', launch_src)
        self.assertIn("shutdown-btn", launch_src)
        self.assertIn("TERMINAL_PLATFORM_STATES", bg_src)
        self.assertIn("chrome.tabs.get", bg_src)

        # 2. hud.css must not leak unscoped global selectors into host light DOM
        css_no_comments = re.sub(r"/\*.*?\*/", "", hud_css, flags=re.DOTALL)
        for prelude in re.findall(r"([^{}]+)\{", css_no_comments):
            for raw_selector in prelude.split(","):
                sel = raw_selector.strip()
                if not sel:
                    continue
                self.assertTrue(
                    sel.startswith("#colliecut-publish-hud-host")
                    or sel.startswith(":host")
                    or sel.startswith(".cc-hud-"),
                    f"hud.css leaks unscoped selector into host page light DOM: {sel!r}",
                )

        # 3. Retry (force: true) must never bypass isRunning concurrency guard
        for name, src in (("douyin.js", douyin_src), ("xiaohongshu.js", xhs_src)):
            self.assertRegex(
                src,
                r"if\s*\(\s*isRunning\s*\)\s*\{\s*return;\s*\}",
                f"{name} must guard isRunning unconditionally before checking opts.force",
            )
            self.assertNotRegex(
                src,
                r"!\s*opts\.force\s*&&\s*\([^)]*isRunning",
                f"{name} must not allow opts.force to bypass isRunning",
            )

        # 4. downloadCoverBtn must preserve/restore its original label on success too
        self.assertIn('downloadCoverBtn.dataset.origLabel = "下载当前封面"', hud_src)
        self.assertRegex(
            hud_src,
            r"await\s+opts\.onDownloadCover\(\);\s*downloadCoverBtn\.textContent\s*=\s*orig;\s*flashButton\(",
            "hud.js must restore downloadCoverBtn.textContent before flashButton on success path",
        )

        # 5. runSequentialPlatformQueue must never fall back to `|| session` or resurrect cleared sessions
        queue_match = re.search(
            r"async function runSequentialPlatformQueue\(session\)\s*\{.*?\n\}",
            bg_src,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(queue_match, "runSequentialPlatformQueue not found in background.js")
        queue_body = queue_match.group(0)
        self.assertNotIn("|| session", queue_body)
        self.assertNotRegex(queue_body, r"postBridgeStatus\s*\(\s*session\b")
        self.assertGreaterEqual(
            queue_body.count("sessionId !== session.sessionId"),
            5,
            "runSequentialPlatformQueue must re-verify sessionId after every await",
        )

        # 6. Extension hygiene invariants (memory-safe Blob chunks, HUD multiline warning, /auth pattern)
        common_src = (EXT_DIR / "adapters" / "common.js").read_text(encoding="utf-8")
        self.assertIn("parts.push(new Blob([bytes]))", common_src)
        self.assertIn("white-space: pre-line;", hud_css)
        xhs_login_match = re.search(
            r"const LOGIN_PATTERNS\s*=\s*\[.*?\];", xhs_src, flags=re.DOTALL
        )
        self.assertIsNotNone(xhs_login_match, "LOGIN_PATTERNS not found in xiaohongshu.js")
        self.assertIn('"/auth"', xhs_login_match.group(0))
        self.assertNotIn('"auth"', xhs_login_match.group(0))
        self.assertGreaterEqual(
            bg_src.count('throw new Error("FILE_TOO_LARGE")'),
            3,
            "attachFileStreamPort must enforce MAX_AUTO_INJECT_BYTES on streaming, trailing, and arrayBuffer chunks",
        )

        # 7. Windows Inno Setup installer must bundle plugins/
        iss_path = REPO_ROOT / "packaging" / "windows" / "colliecut.iss"
        if iss_path.is_file():
            iss_text = iss_path.read_text(encoding="utf-8")
            self.assertIn(r'Source: "{#StageDir}\plugins\*"', iss_text)
            self.assertIn(r'DestDir: "{app}\plugins"', iss_text)

    def test_setup_publish_end_to_end_syncs_extension_bundle(self) -> None:
        """Runs `colliecut --setup-publish` with COLLIECUT_PLUGINS_DIR pointed at a temp dir
        and verifies the real chrome_draft_publisher bundle + extension are synced cleanly.
        """
        with tempfile.TemporaryDirectory(prefix="colliecut_setup_publish_test_") as tmp_str:
            tmp_plugins_dir = Path(tmp_str)
            env = _build_cargo_env(tmp_plugins_dir)
            binary = _locate_colliecut_binary()

            if binary is not None:
                cmd = [str(binary), "--setup-publish"]
            else:
                cmd = [
                    "cargo",
                    "run",
                    "-q",
                    "-p",
                    "app-egui",
                    "--bin",
                    "colliecut",
                    "--",
                    "--setup-publish",
                ]

            proc = subprocess.run(
                cmd,
                cwd=str(REPO_ROOT),
                env=env,
                capture_output=True,
                text=True,
                timeout=300,
                check=False,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"colliecut --setup-publish failed (rc={proc.returncode}):\n"
                f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}",
            )

            raw_out = proc.stdout.strip()
            self.assertTrue(raw_out, f"expected JSON output on stdout, got: {proc.stdout!r}")
            json_start = raw_out.find("{")
            self.assertNotEqual(json_start, -1, f"no JSON object found in stdout: {raw_out!r}")
            payload = json.loads(raw_out[json_start:])
            self.assertEqual(payload.get("plugin_id"), "chrome_draft_publisher")
            synced_ext_dir = Path(payload.get("extension_dir") or "")
            self.assertEqual(synced_ext_dir.resolve(), (tmp_plugins_dir / "chrome_draft_publisher_ext").resolve())
            self.assertGreater(int(payload.get("files_copied", 0)), len(EXPECTED_EXTENSION_FILES))

            # Verify manifest + bridge script + all extension files copied intact
            self.assertTrue((tmp_plugins_dir / "chrome_draft_publisher.json").is_file())
            self.assertTrue((tmp_plugins_dir / "scripts" / "chrome_publish_bridge.py").is_file())
            for rel in EXPECTED_EXTENSION_FILES:
                src_file = EXT_DIR / rel
                dst_file = synced_ext_dir / rel
                self.assertTrue(dst_file.is_file(), f"synced extension file missing: {dst_file}")
                self.assertEqual(
                    dst_file.read_bytes(),
                    src_file.read_bytes(),
                    f"synced file content mismatch for {rel}",
                )


if __name__ == "__main__":
    unittest.main()
