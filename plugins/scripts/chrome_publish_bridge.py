#!/usr/bin/env python3
"""CollieCut Chrome Draft Publisher — Local Detached Loopback Bridge & Launcher.

Zero third-party dependencies (Python 3 stdlib only).

Modes:
1. Launcher mode (default): validates `publish.json`, spawns a detached `--serve`
   daemon on `127.0.0.1:<ephemeral_port>` with a 256-bit one-time token, opens
   Google Chrome to `/launch?token=...` (unless `--no-browser`), waits up to
   `--handshake-timeout` seconds for the MV3 Chrome extension to call
   `POST /handshake`, prints a single final JSON line to stdout, and exits while
   leaving the detached daemon alive.
2. Daemon mode (`--serve`): serves the token-protected local HTTP bridge until
   `POST /shutdown` is called or `--idle-timeout` elapses with no active requests.
"""

from __future__ import annotations

import argparse
import hmac
import html
import http.server
import json
import mimetypes
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser
from pathlib import Path
from typing import Any

CHUNK_SIZE = 65536
MAX_JSON_BODY_BYTES = 1024 * 1024
DAEMON_READY_TIMEOUT_SEC = 5.0
MACOS_CHROME_BIN = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
SAFE_RATIO_RE = re.compile(r"^[A-Za-z0-9_:-]+$")

PLATFORM_LABELS_ZH: dict[str, str] = {
    "douyin": "抖音 Douyin",
    "xiaohongshu": "小红书 Xiaohongshu",
    "weixin_channels": "微信视频号 Weixin Channels",
    "bilibili": "哔哩哔哩 Bilibili",
}


def default_plugins_dir() -> Path:
    """Mirror CollieCut Core's `default_plugins_dir()` resolution."""
    override = os.environ.get("COLLIECUT_PLUGINS_DIR", "").strip()
    if override:
        return Path(override)
    if sys.platform == "darwin":
        home = os.environ.get("HOME", "").strip()
        if home:
            return Path(home) / "Library" / "Application Support" / "CollieCut" / "plugins"
    elif sys.platform == "win32":
        appdata = (os.environ.get("LOCALAPPDATA") or os.environ.get("APPDATA") or "").strip()
        if appdata:
            return Path(appdata) / "CollieCut" / "plugins"
    else:
        xdg = os.environ.get("XDG_CONFIG_HOME", "").strip()
        if xdg:
            return Path(xdg) / "colliecut" / "plugins"
        home = os.environ.get("HOME", "").strip()
        if home:
            return Path(home) / ".config" / "colliecut" / "plugins"
    return Path(tempfile.gettempdir()) / "colliecut-plugins"


def default_extension_dir() -> Path:
    return default_plugins_dir() / "chrome_draft_publisher_ext"


def build_browser_launch_cmd(
    url: str,
    platform_name: str | None = None,
    chrome_profile: str | None = None,
) -> list[str]:
    """Build an OS-appropriate command preferring Google Chrome and optional profile."""
    plat = (platform_name or sys.platform).lower()
    profile = (chrome_profile or "").strip()

    if plat == "darwin" or plat.startswith("mac"):
        if profile:
            return [
                "open",
                "-a",
                "Google Chrome",
                "--args",
                f"--profile-directory={profile}",
                url,
            ]
        return ["open", "-a", "Google Chrome", url]

    if plat.startswith("win"):
        chrome_exe: str | None = None
        if sys.platform.startswith("win"):
            candidates = [
                shutil.which("chrome"),
                shutil.which("chrome.exe"),
                os.path.join(
                    os.environ.get("PROGRAMFILES", r"C:\Program Files"),
                    "Google",
                    "Chrome",
                    "Application",
                    "chrome.exe",
                ),
                os.path.join(
                    os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)"),
                    "Google",
                    "Chrome",
                    "Application",
                    "chrome.exe",
                ),
                os.path.join(
                    os.environ.get("LOCALAPPDATA", ""),
                    "Google",
                    "Chrome",
                    "Application",
                    "chrome.exe",
                ),
            ]
            for cand in candidates:
                if cand and os.path.isfile(cand):
                    chrome_exe = cand
                    break

        if chrome_exe:
            cmd = [chrome_exe]
            if profile:
                cmd.append(f"--profile-directory={profile}")
            cmd.append(url)
            return cmd

        cmd = ["cmd", "/c", "start", "", "chrome"]
        if profile:
            cmd.append(f"--profile-directory={profile}")
        cmd.append(url)
        return cmd

    # Linux and other POSIX systems
    chrome_bin = "google-chrome"
    if sys.platform.startswith("linux"):
        for candidate in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser"):
            found = shutil.which(candidate)
            if found:
                chrome_bin = found
                break
    cmd = [chrome_bin]
    if profile:
        cmd.append(f"--profile-directory={profile}")
    cmd.append(url)
    return cmd


def open_in_chrome(url: str, chrome_profile: str | None = None) -> bool:
    """Launch Google Chrome pointing to `url`, falling back to default browser on failure."""
    profile = (chrome_profile or "").strip()
    stdio_kwargs: dict[str, Any] = {
        "stdin": subprocess.DEVNULL,
        "stdout": subprocess.DEVNULL,
        "stderr": subprocess.DEVNULL,
        "close_fds": True,
    }
    try:
        if sys.platform == "darwin":
            if profile and os.path.isfile(MACOS_CHROME_BIN):
                try:
                    subprocess.Popen(
                        [MACOS_CHROME_BIN, f"--profile-directory={profile}", url],
                        start_new_session=True,
                        **stdio_kwargs,
                    )
                    return True
                except (OSError, subprocess.SubprocessError):
                    pass
            fallback_mac_cmd = ["open", "-a", "Google Chrome", url]
            result = subprocess.run(
                fallback_mac_cmd, timeout=10.0, check=False, **stdio_kwargs
            )
            if result.returncode == 0:
                return True
        elif sys.platform.startswith("win"):
            cmd = build_browser_launch_cmd(url, sys.platform, profile)
            if cmd and cmd[0].lower() in ("cmd", "cmd.exe"):
                result = subprocess.run(cmd, timeout=10.0, check=False, **stdio_kwargs)
                if result.returncode == 0:
                    return True
            else:
                win_kwargs = dict(stdio_kwargs)
                win_kwargs["creationflags"] = (
                    getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
                    | getattr(subprocess, "DETACHED_PROCESS", 0)
                )
                subprocess.Popen(cmd, **win_kwargs)
                return True
        else:
            cmd = build_browser_launch_cmd(url, sys.platform, profile)
            posix_kwargs = dict(stdio_kwargs)
            if os.name == "posix":
                posix_kwargs["start_new_session"] = True
            subprocess.Popen(cmd, **posix_kwargs)
            return True
    except (OSError, subprocess.SubprocessError):
        pass
    try:
        return bool(webbrowser.open(url))
    except Exception:
        return False


def load_manifest(manifest_path: Path) -> dict[str, Any]:
    if not manifest_path.is_file():
        raise FileNotFoundError(f"publish manifest not found: {manifest_path}")
    raw = manifest_path.read_text(encoding="utf-8")
    data = json.loads(raw)
    if not isinstance(data, dict):
        raise ValueError("publish manifest root must be a JSON object")
    video = data.get("video")
    if not isinstance(video, dict) or not isinstance(video.get("path"), str) or not video["path"].strip():
        raise ValueError("publish manifest missing valid `video.path`")
    return data


def resolve_platforms(manifest: dict[str, Any], requested: list[str] | str | None) -> list[str]:
    platforms_map = manifest.get("platforms")
    if not isinstance(platforms_map, dict):
        platforms_map = {}

    lower_to_key = {k.lower(): k for k in platforms_map}

    req_list: list[str] = []
    if isinstance(requested, str):
        req_list = [item.strip() for item in requested.split(",") if item.strip()]
    elif isinstance(requested, list):
        for item in requested:
            for part in str(item).split(","):
                cleaned = part.strip()
                if cleaned:
                    req_list.append(cleaned)

    if req_list:
        queued: list[str] = []
        seen: set[str] = set()
        for item in req_list:
            canonical = lower_to_key.get(item.lower())
            if canonical and canonical not in seen:
                seen.add(canonical)
                queued.append(canonical)
        if not queued:
            available = ", ".join(platforms_map.keys()) or "(none)"
            raise ValueError(
                f"none of the requested platforms ({', '.join(req_list)}) exist in manifest (available: {available})"
            )
        return queued

    return [
        key
        for key, spec in platforms_map.items()
        if isinstance(spec, dict) and bool(spec.get("enabled", False))
    ]


def build_cover_whitelist(
    manifest: dict[str, Any],
) -> tuple[dict[str, tuple[str, Path]], dict[str, Path]]:
    """Build strict cover whitelist mapping canonical ratios and lookup variants to Paths."""
    covers_raw = manifest.get("covers")
    if not isinstance(covers_raw, dict):
        return {}, {}

    canonical: dict[str, tuple[str, Path]] = {}
    lookup: dict[str, Path] = {}

    for raw_key, raw_path in covers_raw.items():
        if not isinstance(raw_key, str) or not isinstance(raw_path, str):
            continue
        key = raw_key.strip()
        if (
            not key
            or ".." in key
            or "/" in key
            or "\\" in key
            or not SAFE_RATIO_RE.match(key)
        ):
            continue
        path_str = raw_path.strip()
        if not path_str:
            continue
        resolved = Path(path_str).expanduser().resolve()
        if not resolved.is_file():
            continue

        x_slug = re.sub(r"^(\d+):(\d+)$", r"\1x\2", key)
        colon_form = re.sub(r"^(\d+)x(\d+)$", r"\1:\2", key)
        canonical[key] = (x_slug, resolved)
        lookup[key] = resolved
        lookup[x_slug] = resolved
        lookup[colon_form] = resolved

    return canonical, lookup


def _header_safe_filename(filename: str) -> str:
    clean = filename.replace("\r", "").replace("\n", "")
    if clean.isascii():
        return clean
    return urllib.parse.quote(clean, safe="")


ALLOWED_CORS_ORIGIN_RE = re.compile(
    r"chrome-extension://[a-p]{32}|http://127\.0\.0\.1(?::\d{1,5})?"
)


def _is_allowed_cors_origin(origin: str | None) -> bool:
    if not origin:
        return False
    return ALLOWED_CORS_ORIGIN_RE.fullmatch(origin) is not None


def _guess_image_content_type(path: Path) -> str:
    ext = path.suffix.lower()
    if ext == ".png":
        return "image/png"
    if ext in (".jpg", ".jpeg"):
        return "image/jpeg"
    if ext == ".webp":
        return "image/webp"
    if ext == ".gif":
        return "image/gif"
    guessed, _ = mimetypes.guess_type(str(path))
    return guessed or "application/octet-stream"


def _guess_video_content_type(path: Path) -> str:
    if path.suffix.lower() == ".mp4":
        return "video/mp4"
    guessed, _ = mimetypes.guess_type(str(path))
    return guessed or "video/mp4"


def _safe_json_for_script(obj: Any) -> str:
    return json.dumps(obj, ensure_ascii=False).replace("<", "\\u003c")


class BridgeState:
    def __init__(
        self,
        *,
        manifest_path: Path,
        manifest: dict[str, Any],
        platforms_queued: list[str],
        video_path: Path,
        canonical_covers: dict[str, tuple[str, Path]],
        cover_lookup: dict[str, Path],
        token: str,
        port: int,
        idle_timeout: float,
        extension_dir: Path,
    ) -> None:
        self.manifest_path = manifest_path
        self.manifest = manifest
        self.platforms_queued = platforms_queued
        self.video_path = video_path
        self.canonical_covers = canonical_covers
        self.cover_lookup = cover_lookup
        self.token = token
        self.port = port
        self.idle_timeout = max(0.1, float(idle_timeout))
        self.extension_dir = extension_dir

        self.lock = threading.Lock()
        self.started_at = time.time()
        self.last_activity = time.monotonic()
        self.handshake_received = False
        self.handshake_at: float | None = None
        self.extension_info: dict[str, Any] = {}
        self.shutdown_requested = False
        self.platform_statuses: dict[str, dict[str, Any]] = {
            plat: {
                "platform": plat,
                "state": "queued",
                "steps": [],
                "detail": "等待扩展接管",
                "updated_at": self.started_at,
            }
            for plat in platforms_queued
        }

    def touch(self) -> None:
        with self.lock:
            self.last_activity = time.monotonic()

    def record_handshake(self, info: dict[str, Any] | None = None) -> None:
        now = time.time()
        with self.lock:
            self.handshake_received = True
            self.handshake_at = now
            if isinstance(info, dict):
                self.extension_info.update(info)
            self.last_activity = time.monotonic()

    def update_platform_status(
        self,
        platform: str,
        state: str,
        steps: list[str],
        detail: str,
    ) -> dict[str, Any]:
        entry = {
            "platform": platform,
            "state": state,
            "steps": steps,
            "detail": detail,
            "updated_at": time.time(),
        }
        with self.lock:
            self.platform_statuses[platform] = entry
            self.last_activity = time.monotonic()
        return entry

    def snapshot_status(self) -> dict[str, Any]:
        with self.lock:
            return {
                "handshake_received": self.handshake_received,
                "handshake_at": self.handshake_at,
                "extension_info": dict(self.extension_info),
                "platforms_queued": list(self.platforms_queued),
                "platforms": {k: dict(v) for k, v in self.platform_statuses.items()},
                "shutdown_requested": self.shutdown_requested,
            }

    def build_session_payload(self) -> dict[str, Any]:
        base = f"http://127.0.0.1:{self.port}"
        video_size = self.video_path.stat().st_size if self.video_path.is_file() else 0
        covers_urls = {
            ratio_key: f"{base}/file/cover/{x_slug}?token={self.token}"
            for ratio_key, (x_slug, _path) in self.canonical_covers.items()
        }
        return {
            "manifest": self.manifest,
            "platforms_queued": list(self.platforms_queued),
            "files": {
                "video_url": f"{base}/file/video?token={self.token}",
                "video_filename": self.video_path.name,
                "video_size_bytes": video_size,
                "covers": covers_urls,
            },
        }


def render_launch_html(state: BridgeState) -> str:
    title = str(state.manifest.get("title") or "CollieCut Publish Session")
    escaped_title = html.escape(title, quote=True)
    escaped_token = html.escape(state.token, quote=True)
    ext_dir_str = str(state.extension_dir)
    escaped_ext_dir = html.escape(ext_dir_str, quote=True)
    video_meta = state.manifest.get("video") or {}
    video_path_str = str(state.video_path)
    video_size_mb = (
        state.video_path.stat().st_size / (1024 * 1024)
        if state.video_path.is_file()
        else float(video_meta.get("size_bytes") or 0) / (1024 * 1024)
    )
    video_res = f"{video_meta.get('width') or '?'}×{video_meta.get('height') or '?'}"
    video_dur = f"{float(video_meta.get('duration_sec') or 0.0):.1f}s"

    platforms_map = state.manifest.get("platforms") or {}
    covers_map = state.manifest.get("covers") or {}

    fallback_cards_html: list[str] = []
    for plat in state.platforms_queued:
        spec = platforms_map.get(plat) or {}
        label = PLATFORM_LABELS_ZH.get(plat, plat)
        p_title = str(spec.get("title") or "")
        p_desc = str(spec.get("description") or "")
        p_tags = [str(t) for t in (spec.get("tags") or []) if str(t).strip()]
        tags_hash_line = " ".join(f"#{t.lstrip('#')}" for t in p_tags)
        cover_ratio = str(spec.get("cover_ratio") or "")
        cover_file = str(covers_map.get(cover_ratio) or "")
        declared_ai = bool(spec.get("declared_ai", False))
        original = bool(spec.get("original", False))
        checklist = [str(c) for c in (spec.get("checklist") or []) if str(c).strip()]

        badges = []
        if cover_ratio:
            badges.append(f'<span class="badge">封面比例 {html.escape(cover_ratio)}</span>')
        if declared_ai:
            badges.append('<span class="badge badge-warn">需勾选 AI 创作声明</span>')
        if original:
            badges.append('<span class="badge badge-ok">声明原创</span>')

        checklist_html = ""
        if checklist:
            items = "".join(f"<li>{html.escape(item)}</li>" for item in checklist)
            checklist_html = f'<div class="field"><div class="label">发布前检查清单</div><ul class="checklist">{items}</ul></div>'

        cover_html = ""
        if cover_file:
            cover_html = (
                f'<div class="field"><div class="label">封面文件 ({html.escape(cover_ratio)})</div>'
                f'<div class="copy-row"><code class="path-box">{html.escape(cover_file)}</code>'
                f'<button type="button" class="btn-copy" data-copy="{html.escape(cover_file, quote=True)}">复制路径</button></div></div>'
            )

        fallback_cards_html.append(
            f"""
            <article class="card fallback-card" data-platform="{html.escape(plat, quote=True)}">
              <div class="card-head">
                <h3>{html.escape(label)}</h3>
                <div class="badges">{''.join(badges)}</div>
              </div>
              <div class="field">
                <div class="label">标题 Title</div>
                <div class="copy-row">
                  <div class="value-box">{html.escape(p_title)}</div>
                  <button type="button" class="btn-copy" data-copy="{html.escape(p_title, quote=True)}">一键复制标题</button>
                </div>
              </div>
              <div class="field">
                <div class="label">简介 / 正文 Description</div>
                <div class="copy-row">
                  <div class="value-box multiline">{html.escape(p_desc)}</div>
                  <button type="button" class="btn-copy" data-copy="{html.escape(p_desc, quote=True)}">一键复制简介</button>
                </div>
              </div>
              <div class="field">
                <div class="label">话题标签 Tags</div>
                <div class="copy-row">
                  <div class="value-box">{html.escape(tags_hash_line)}</div>
                  <button type="button" class="btn-copy" data-copy="{html.escape(tags_hash_line, quote=True)}">一键复制标签</button>
                </div>
              </div>
              {cover_html}
              {checklist_html}
            </article>
            """
        )

    js_config = _safe_json_for_script(
        {
            "port": state.port,
            "token": state.token,
            "platformsQueued": state.platforms_queued,
            "platformLabels": PLATFORM_LABELS_ZH,
        }
    )

    return f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="colliecut-bridge" data-port="{state.port}" data-token="{escaped_token}">
  <title>CollieCut 发布控制台 · {escaped_title}</title>
  <style>
    :root {{
      --bg: #0f1115;
      --panel: #171b22;
      --panel-2: #1f2530;
      --border: #2c3444;
      --text: #eef2f8;
      --muted: #98a4b8;
      --accent: #4f8cff;
      --ok: #2ecc71;
      --warn: #f5a623;
      --danger: #ff5c6c;
    }}
    * {{ box-sizing: border-box; }}
    body {{
      margin: 0;
      font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", "Microsoft YaHei", "Segoe UI", sans-serif;
      background: var(--bg);
      color: var(--text);
      line-height: 1.55;
    }}
    .wrap {{ max-width: 980px; margin: 0 auto; padding: 24px 20px 64px; }}
    header {{
      display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center;
      gap: 16px; border-bottom: 1px solid var(--border); padding-bottom: 18px; margin-bottom: 20px;
    }}
    h1 {{ font-size: 22px; margin: 0 0 6px; }}
    h2 {{ font-size: 16px; margin: 24px 0 12px; color: #dbe4f3; }}
    h3 {{ font-size: 15px; margin: 0; }}
    .meta {{ color: var(--muted); font-size: 13px; }}
    .banner {{
      background: var(--panel); border: 1px solid var(--border); border-left: 4px solid var(--warn);
      border-radius: 10px; padding: 14px 16px; margin-bottom: 18px;
      display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 12px;
    }}
    .banner.connected {{ border-left-color: var(--ok); }}
    .banner.closed {{ border-left-color: var(--danger); }}
    .btn {{
      border: 1px solid var(--border); background: var(--panel-2); color: var(--text);
      padding: 8px 14px; border-radius: 8px; cursor: pointer; font-size: 13px;
    }}
    .btn:hover {{ border-color: var(--accent); }}
    .btn-danger {{ background: rgba(255,92,108,0.14); border-color: rgba(255,92,108,0.45); color: #ff9ba5; }}
    .btn-copy {{
      flex-shrink: 0; border: 1px solid var(--border); background: #263042; color: #dce7ff;
      padding: 6px 10px; border-radius: 6px; cursor: pointer; font-size: 12px;
    }}
    .btn-copy:hover {{ border-color: var(--accent); }}
    .guide {{
      background: var(--panel); border: 1px solid var(--border); border-radius: 10px;
      padding: 16px 18px; margin-bottom: 20px;
    }}
    .guide ol {{ margin: 10px 0 0; padding-left: 20px; }}
    .guide li {{ margin: 8px 0; }}
    .grid {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 12px; }}
    .card {{
      background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px;
    }}
    .status-pill {{
      display: inline-block; font-size: 12px; padding: 2px 8px; border-radius: 999px;
      background: #273042; color: #c7d6f5; margin-top: 6px;
    }}
    .status-pill.draft_ready, .status-pill.done {{ background: rgba(46,204,113,0.18); color: #75f0a9; }}
    .status-pill.error, .status-pill.failed {{ background: rgba(255,92,108,0.18); color: #ff9ba5; }}
    .status-pill.running, .status-pill.uploading {{ background: rgba(79,140,255,0.2); color: #9ec0ff; }}
    .steps {{ margin: 8px 0 0; padding-left: 18px; color: var(--muted); font-size: 12px; }}
    .detail {{ margin-top: 8px; font-size: 12px; color: var(--muted); word-break: break-word; }}
    .fallback-list {{ display: flex; flex-direction: column; gap: 14px; }}
    .card-head {{ display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; margin-bottom: 10px; }}
    .badges {{ display: flex; flex-wrap: wrap; gap: 6px; }}
    .badge {{ font-size: 11px; padding: 2px 8px; border-radius: 6px; background: var(--panel-2); color: var(--muted); border: 1px solid var(--border); }}
    .badge-warn {{ color: #ffd080; border-color: rgba(245,166,35,0.45); }}
    .badge-ok {{ color: #8af0b6; border-color: rgba(46,204,113,0.45); }}
    .field {{ margin-top: 10px; }}
    .label {{ font-size: 12px; color: var(--muted); margin-bottom: 4px; }}
    .copy-row {{ display: flex; align-items: flex-start; gap: 10px; }}
    .value-box, .path-box {{
      flex: 1; background: var(--panel-2); border: 1px solid var(--border); border-radius: 6px;
      padding: 8px 10px; font-size: 13px; word-break: break-word;
    }}
    .multiline {{ white-space: pre-wrap; }}
    code {{ font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 12px; }}
    .checklist {{ margin: 4px 0 0; padding-left: 18px; font-size: 13px; color: #cfd8e8; }}
  </style>
</head>
<body>
  <div class="wrap">
    <header>
      <div>
        <h1>CollieCut 多平台草稿发布控制台</h1>
        <div class="meta">作品：{escaped_title} · 视频 {html.escape(video_res)} · {html.escape(video_dur)} · {video_size_mb:.1f} MB</div>
      </div>
      <button id="shutdown-btn" type="button" class="btn btn-danger">结束本次会话</button>
    </header>

    <section id="banner" class="banner">
      <div id="banner-text">等待 CollieCut Chrome 扩展接管（未安装请按以下 3 步加载，或直接用下方快捷复制）</div>
      <div class="meta" id="bridge-meta">127.0.0.1:{state.port}</div>
    </section>

    <section id="setup-guide" class="guide">
      <h3>Chrome 扩展 3 步加载指南 / Unpacked Extension Setup</h3>
      <ol>
        <li>
          在 Chrome 地址栏打开 <code>chrome://extensions</code> 并开启右上角「开发者模式」
          <button type="button" class="btn-copy" data-copy="chrome://extensions">复制地址</button>
        </li>
        <li>
          点击「加载已解压的扩展程序 (Load unpacked)」，选择目录：
          <div class="copy-row" style="margin-top:6px;">
            <code class="path-box">{escaped_ext_dir}</code>
            <button type="button" class="btn-copy" data-copy="{escaped_ext_dir}">复制目录路径</button>
          </div>
        </li>
        <li>安装完成后刷新本页（或重新在 CollieCut 点击发布），扩展将自动接管并打开各平台创作后台填写草稿（绝不自动点击最终发布）。</li>
      </ol>
    </section>

    <h2>各平台实时填充进度 / Live Platform Progress</h2>
    <section id="status-grid" class="grid"></section>

    <h2>快捷复制与本地素材（手动兜底）/ One-Click Copy Fallback</h2>
    <div class="card" style="margin-bottom:14px;">
      <div class="label">本地成片路径 Video Path</div>
      <div class="copy-row">
        <code class="path-box">{html.escape(video_path_str)}</code>
        <button type="button" class="btn-copy" data-copy="{html.escape(video_path_str, quote=True)}">复制视频路径</button>
      </div>
    </div>
    <section class="fallback-list">
      {''.join(fallback_cards_html)}
    </section>
  </div>

  <script>
    const CFG = {js_config};
    const bannerEl = document.getElementById("banner");
    const bannerTextEl = document.getElementById("banner-text");
    const setupGuideEl = document.getElementById("setup-guide");
    const statusGridEl = document.getElementById("status-grid");
    const shutdownBtn = document.getElementById("shutdown-btn");
    let pollTimer = null;

    function copyText(text, btn) {{
      const done = () => {{
        const orig = btn.textContent;
        btn.textContent = "已复制 ✓";
        setTimeout(() => {{ btn.textContent = orig; }}, 1400);
      }};
      if (navigator.clipboard && navigator.clipboard.writeText) {{
        navigator.clipboard.writeText(text).then(done).catch(() => fallbackCopy(text, done));
      }} else {{
        fallbackCopy(text, done);
      }}
    }}

    function fallbackCopy(text, cb) {{
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try {{ document.execCommand("copy"); }} catch (_e) {{}}
      document.body.removeChild(ta);
      cb();
    }}

    document.querySelectorAll(".btn-copy").forEach((btn) => {{
      btn.addEventListener("click", () => copyText(btn.getAttribute("data-copy") || "", btn));
    }});

    function renderStatuses(data) {{
      if (data.handshake_received) {{
        bannerEl.classList.add("connected");
        bannerTextEl.textContent = "CollieCut Chrome 扩展已接管，正在自动填充各平台草稿（完成后请人工复核并点击发布）";
        setupGuideEl.style.display = "none";
      }}
      statusGridEl.innerHTML = "";
      const list = data.platforms_queued || CFG.platformsQueued || [];
      const map = data.platforms || {{}};
      list.forEach((plat) => {{
        const info = map[plat] || {{ state: "queued", steps: [], detail: "等待中" }};
        const card = document.createElement("div");
        card.className = "card";

        const h3 = document.createElement("h3");
        h3.textContent = (CFG.platformLabels && CFG.platformLabels[plat]) || plat;
        card.appendChild(h3);

        const pill = document.createElement("div");
        pill.className = "status-pill " + String(info.state || "queued");
        pill.textContent = String(info.state || "queued");
        card.appendChild(pill);

        if (info.detail) {{
          const d = document.createElement("div");
          d.className = "detail";
          d.textContent = String(info.detail);
          card.appendChild(d);
        }}

        if (Array.isArray(info.steps) && info.steps.length > 0) {{
          const ul = document.createElement("ul");
          ul.className = "steps";
          info.steps.forEach((step) => {{
            const li = document.createElement("li");
            li.textContent = String(step);
            ul.appendChild(li);
          }});
          card.appendChild(ul);
        }}

        statusGridEl.appendChild(card);
      }});
    }}

    async function pollStatus() {{
      try {{
        const res = await fetch("/status?token=" + encodeURIComponent(CFG.token) + "&poll=1", {{ cache: "no-store" }});
        if (!res.ok) return;
        const data = await res.json();
        renderStatuses(data);
        if (data.shutdown_requested) {{
          clearInterval(pollTimer);
        }}
      }} catch (_err) {{
        // Bridge stopped or restarting
      }}
    }}

    shutdownBtn.addEventListener("click", async () => {{
      shutdownBtn.disabled = true;
      try {{
        await fetch("/shutdown?token=" + encodeURIComponent(CFG.token), {{
          method: "POST",
          headers: {{ "Content-Type": "application/json" }},
          body: "{{}}"
        }});
      }} catch (_err) {{}}
      if (pollTimer) clearInterval(pollTimer);
      bannerEl.classList.remove("connected");
      bannerEl.classList.add("closed");
      bannerTextEl.textContent = "本次发布会话已安全结束，桥接服务已退出，您可以关闭此页面。";
    }});

    pollStatus();
    pollTimer = setInterval(pollStatus, 1500);
  </script>
</body>
</html>
"""


class BridgeHTTPServer(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(
        self,
        server_address: tuple[str, int],
        handler_cls: type[http.server.BaseHTTPRequestHandler],
        state: BridgeState,
    ) -> None:
        self.bridge_state = state
        super().__init__(server_address, handler_cls)
        self.bridge_state.port = int(self.server_address[1])


class BridgeRequestHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server: BridgeHTTPServer

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
        return

    @property
    def state(self) -> BridgeState:
        return self.server.bridge_state

    def _split_target(self) -> tuple[str, dict[str, list[str]]]:
        raw_path, _, raw_query = self.path.partition("?")
        return raw_path, urllib.parse.parse_qs(raw_query, keep_blank_values=True)

    def _check_token(self, query: dict[str, list[str]]) -> bool:
        tokens = query.get("token")
        if not tokens:
            return False
        provided = tokens[0]
        return hmac.compare_digest(provided, self.state.token)

    def _send_cors_headers(self) -> None:
        origin = self.headers.get("Origin")
        if _is_allowed_cors_origin(origin):
            self.send_header("Access-Control-Allow-Origin", origin)
            self.send_header("Vary", "Origin")
            self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            self.send_header("Access-Control-Allow-Headers", "Content-Type")
            self.send_header(
                "Access-Control-Expose-Headers", "X-Filename, Content-Length, Content-Type"
            )

    def _send_bytes(
        self,
        status: int,
        body: bytes,
        content_type: str,
        extra_headers: dict[str, str] | None = None,
    ) -> None:
        self.send_response(status)
        self._send_cors_headers()
        self.send_header("Connection", "close")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        if extra_headers:
            for k, v in extra_headers.items():
                self.send_header(k, v)
        self.end_headers()
        if body:
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

    def _send_json(self, status: int, payload: Any) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self._send_bytes(status, body, "application/json; charset=utf-8")

    def _read_json_body(self) -> tuple[dict[str, Any] | None, str | None]:
        raw_len = self.headers.get("Content-Length")
        if not raw_len:
            return {}, None
        try:
            length = int(raw_len)
        except ValueError:
            return None, "invalid Content-Length"
        if length < 0 or length > MAX_JSON_BODY_BYTES:
            return None, "request body too large"
        if length == 0:
            return {}, None
        raw = self.rfile.read(length)
        if not raw.strip():
            return {}, None
        try:
            parsed = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            return None, f"invalid JSON body: {exc}"
        if not isinstance(parsed, dict):
            return None, "JSON body must be an object"
        return parsed, None

    def _stream_file(self, path: Path, content_type: str) -> None:
        if not path.is_file():
            self._send_json(404, {"error": "file_not_found"})
            return
        size = path.stat().st_size
        safe_name = _header_safe_filename(path.name)
        utf8_name = urllib.parse.quote(path.name, safe="")
        self.send_response(200)
        self._send_cors_headers()
        self.send_header("Connection", "close")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(size))
        self.send_header("X-Filename", safe_name)
        cd_name = safe_name.replace("\\", "\\\\").replace('"', '\\"')
        self.send_header(
            "Content-Disposition",
            f'inline; filename="{cd_name}"; filename*=UTF-8\'\'{utf8_name}',
        )
        self.end_headers()
        try:
            with path.open("rb") as fh:
                while True:
                    chunk = fh.read(CHUNK_SIZE)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_OPTIONS(self) -> None:
        origin = self.headers.get("Origin")
        if not _is_allowed_cors_origin(origin):
            self._send_json(403, {"error": "origin_not_allowed"})
            return
        self.send_response(204)
        self._send_cors_headers()
        self.send_header("Connection", "close")
        self.send_header("Access-Control-Max-Age", "600")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self) -> None:
        raw_path, query = self._split_target()
        if not self._check_token(query):
            self._send_json(403, {"error": "forbidden"})
            return

        decoded_path = urllib.parse.unquote(raw_path)
        if ".." in raw_path or ".." in decoded_path or "\\" in raw_path or "\\" in decoded_path:
            self._send_json(403, {"error": "path_traversal_rejected"})
            return

        if raw_path == "/launch":
            self.state.touch()
            body = render_launch_html(self.state).encode("utf-8")
            self._send_bytes(200, body, "text/html; charset=utf-8")
            return

        if raw_path == "/session":
            self.state.touch()
            self._send_json(200, self.state.build_session_payload())
            return

        if raw_path == "/status":
            is_bg_poll = (query.get("poll") or [""])[0] == "1"
            if not is_bg_poll:
                self.state.touch()
            self._send_json(200, self.state.snapshot_status())
            return

        if raw_path == "/file/video":
            self.state.touch()
            self._stream_file(
                self.state.video_path, _guess_video_content_type(self.state.video_path)
            )
            return

        if raw_path.startswith("/file/cover/"):
            ratio_raw = raw_path[len("/file/cover/") :]
            ratio = urllib.parse.unquote(ratio_raw)
            if (
                not ratio
                or "/" in ratio
                or "\\" in ratio
                or ".." in ratio
                or "\x00" in ratio
            ):
                self._send_json(403, {"error": "invalid_cover_ratio"})
                return
            cover_path = self.state.cover_lookup.get(ratio)
            if cover_path is None:
                self._send_json(404, {"error": "cover_not_found"})
                return
            self.state.touch()
            self._stream_file(cover_path, _guess_image_content_type(cover_path))
            return

        self._send_json(404, {"error": "not_found"})

    def do_POST(self) -> None:
        raw_path, query = self._split_target()
        if not self._check_token(query):
            self._send_json(403, {"error": "forbidden"})
            return

        if raw_path == "/handshake":
            body, err = self._read_json_body()
            if err is not None:
                self._send_json(400, {"error": err})
                return
            self.state.record_handshake(body)
            self._send_json(
                200,
                {
                    "ok": True,
                    "status": "session_accepted",
                    "platforms_queued": list(self.state.platforms_queued),
                },
            )
            return

        if raw_path == "/status":
            body, err = self._read_json_body()
            if err is not None or body is None:
                self._send_json(400, {"error": err or "invalid_body"})
                return
            platform = str(body.get("platform") or "").strip()
            if not platform:
                self._send_json(400, {"error": "missing platform"})
                return
            p_state = str(body.get("state") or "running").strip()
            raw_steps = body.get("steps")
            steps = [str(s) for s in raw_steps] if isinstance(raw_steps, list) else []
            detail = str(body.get("detail") or "")
            entry = self.state.update_platform_status(platform, p_state, steps, detail)
            self._send_json(200, {"ok": True, "platform": platform, "status": entry})
            return

        if raw_path == "/shutdown":
            with self.state.lock:
                self.state.shutdown_requested = True
            self._send_json(200, {"ok": True, "status": "shutting_down"})
            threading.Thread(target=self.server.shutdown, daemon=True).start()
            return

        self._send_json(404, {"error": "not_found"})


def create_bridge_server(
    *,
    manifest_path: Path,
    platforms: list[str] | str | None = None,
    token: str | None = None,
    port: int = 0,
    idle_timeout: float = 900.0,
    extension_dir: Path | None = None,
) -> tuple[BridgeHTTPServer, BridgeState]:
    manifest = load_manifest(manifest_path)
    video_path = Path(manifest["video"]["path"]).expanduser().resolve()
    if not video_path.is_file():
        raise FileNotFoundError(f"video file not found: {video_path}")
    platforms_queued = resolve_platforms(manifest, platforms)
    canonical_covers, cover_lookup = build_cover_whitelist(manifest)
    resolved_token = (token or "").strip() or secrets.token_urlsafe(32)
    ext_dir = extension_dir or default_extension_dir()

    state = BridgeState(
        manifest_path=manifest_path.resolve(),
        manifest=manifest,
        platforms_queued=platforms_queued,
        video_path=video_path,
        canonical_covers=canonical_covers,
        cover_lookup=cover_lookup,
        token=resolved_token,
        port=port,
        idle_timeout=idle_timeout,
        extension_dir=ext_dir,
    )
    server = BridgeHTTPServer(("127.0.0.1", port), BridgeRequestHandler, state)
    return server, state


def _atomic_write_json(path: Path, data: dict[str, Any], mode: int = 0o600) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.parent / f".{path.name}.tmp.{os.getpid()}.{secrets.token_hex(4)}"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    fd = os.open(str(tmp_path), flags, mode)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(json.dumps(data, ensure_ascii=False))
        os.replace(tmp_path, path)
    except BaseException:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise


def _terminate_process(proc: subprocess.Popen[Any]) -> None:
    if proc.poll() is not None:
        return
    try:
        proc.terminate()
        proc.wait(timeout=1.5)
    except subprocess.TimeoutExpired:
        try:
            proc.kill()
            proc.wait(timeout=1.5)
        except (OSError, subprocess.SubprocessError):
            pass
    except OSError:
        pass


def run_serve_mode(args: argparse.Namespace) -> int:
    ext_dir = Path(args.extension_dir) if args.extension_dir else None
    server, state = create_bridge_server(
        manifest_path=Path(args.manifest),
        platforms=args.platforms,
        token=None,
        port=args.port,
        idle_timeout=args.idle_timeout,
        extension_dir=ext_dir,
    )

    stop_watchdog = threading.Event()

    def _watchdog() -> None:
        check_interval = min(1.0, max(0.05, state.idle_timeout / 4.0))
        while not stop_watchdog.wait(check_interval):
            with state.lock:
                elapsed = time.monotonic() - state.last_activity
                shutdown_req = state.shutdown_requested
            if shutdown_req or elapsed >= state.idle_timeout:
                server.shutdown()
                return

    watchdog_thread = threading.Thread(target=_watchdog, daemon=True)
    watchdog_thread.start()

    def _handle_signal(_signum: int, _frame: Any) -> None:
        stop_watchdog.set()
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, _handle_signal)
    signal.signal(signal.SIGINT, _handle_signal)

    if args.ready_file:
        _atomic_write_json(
            Path(args.ready_file),
            {
                "port": state.port,
                "token": state.token,
                "pid": os.getpid(),
                "platforms_queued": state.platforms_queued,
            },
        )

    try:
        server.serve_forever(poll_interval=0.2)
    finally:
        stop_watchdog.set()
        server.server_close()
    return 0


def _poll_loopback_status(port: int, token: str, timeout: float = 1.0) -> dict[str, Any] | None:
    url = f"http://127.0.0.1:{port}/status?token={urllib.parse.quote(token, safe='')}&poll=1"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(url, timeout=timeout) as resp:
            if resp.status == 200:
                return json.loads(resp.read().decode("utf-8"))
    except (OSError, urllib.error.URLError, json.JSONDecodeError):
        return None
    return None


def _emit_report(report: dict[str, Any]) -> None:
    print(json.dumps(report, ensure_ascii=False), flush=True)


def run_launcher_mode(args: argparse.Namespace) -> int:
    manifest_path = Path(args.manifest).expanduser().resolve()
    try:
        manifest = load_manifest(manifest_path)
        video_path = Path(manifest["video"]["path"]).expanduser().resolve()
        if not video_path.is_file():
            raise FileNotFoundError(f"video file not found: {video_path}")
        platforms_queued = resolve_platforms(manifest, args.platforms)
    except Exception as exc:
        _emit_report(
            {
                "status": "failed",
                "launch_url": None,
                "bridge_pid": None,
                "port": None,
                "platforms_queued": [],
                "message": str(exc),
            }
        )
        return 1

    ready_dir = Path(tempfile.mkdtemp(prefix="colliecut_bridge_"))
    if os.name == "posix":
        try:
            os.chmod(ready_dir, 0o700)
        except OSError:
            pass
    ready_file = ready_dir / "ready.json"

    serve_cmd = [
        sys.executable,
        str(Path(__file__).resolve()),
        "--serve",
        "--manifest",
        str(manifest_path),
        "--platforms",
        ",".join(platforms_queued),
        "--idle-timeout",
        str(args.idle_timeout),
        "--ready-file",
        str(ready_file),
    ]
    if args.extension_dir:
        serve_cmd.extend(["--extension-dir", str(args.extension_dir)])

    popen_kwargs: dict[str, Any] = {
        "stdin": subprocess.DEVNULL,
        "stdout": subprocess.DEVNULL,
        "stderr": subprocess.DEVNULL,
        "close_fds": True,
    }
    if os.name == "posix":
        popen_kwargs["start_new_session"] = True
    elif os.name == "nt":
        popen_kwargs["creationflags"] = (
            getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
            | getattr(subprocess, "DETACHED_PROCESS", 0)
        )

    proc: subprocess.Popen[Any] | None = None
    ready_info: dict[str, Any] | None = None
    try:
        proc = subprocess.Popen(serve_cmd, **popen_kwargs)
        ready_deadline = time.monotonic() + DAEMON_READY_TIMEOUT_SEC
        while time.monotonic() < ready_deadline:
            if ready_file.is_file():
                try:
                    ready_info = json.loads(ready_file.read_text(encoding="utf-8"))
                    break
                except (OSError, json.JSONDecodeError):
                    pass
            if proc.poll() is not None:
                break
            time.sleep(0.05)
    except Exception as exc:
        if proc is not None:
            _terminate_process(proc)
        _emit_report(
            {
                "status": "failed",
                "launch_url": None,
                "bridge_pid": proc.pid if proc is not None else None,
                "port": None,
                "platforms_queued": platforms_queued,
                "message": f"failed to start detached bridge daemon: {exc}",
            }
        )
        return 1
    finally:
        shutil.rmtree(ready_dir, ignore_errors=True)

    token = str(ready_info.get("token") or "").strip() if isinstance(ready_info, dict) else ""
    if not isinstance(ready_info, dict) or "port" not in ready_info or not token:
        if proc is not None:
            _terminate_process(proc)
        _emit_report(
            {
                "status": "failed",
                "launch_url": None,
                "bridge_pid": proc.pid if proc is not None else None,
                "port": None,
                "platforms_queued": platforms_queued,
                "message": "detached bridge daemon failed to start",
            }
        )
        return 1

    try:
        port = int(ready_info["port"])
        bridge_pid = int(ready_info.get("pid", proc.pid))
        launch_url = f"http://127.0.0.1:{port}/launch?token={token}"

        if args.launch_info_file:
            _atomic_write_json(
                Path(args.launch_info_file),
                {
                    "launch_url": launch_url,
                    "bridge_pid": bridge_pid,
                    "port": port,
                    "platforms_queued": platforms_queued,
                },
            )
    except Exception as exc:
        _terminate_process(proc)
        _emit_report(
            {
                "status": "failed",
                "launch_url": None,
                "bridge_pid": proc.pid,
                "port": None,
                "platforms_queued": platforms_queued,
                "message": f"launcher initialization failed: {exc}",
            }
        )
        return 1

    chrome_profile = (args.chrome_profile or "").strip() or os.environ.get(
        "COLLIECUT_CHROME_PROFILE", ""
    ).strip()
    if not args.no_browser:
        open_in_chrome(launch_url, chrome_profile or None)

    final_status = "launched_waiting_extension"
    failure_message: str | None = None
    handshake_timeout = max(0.0, float(args.handshake_timeout))
    deadline = time.monotonic() + handshake_timeout
    while True:
        if proc.poll() is not None:
            final_status = "failed"
            failure_message = "detached bridge daemon exited before handshake"
            break
        status_doc = _poll_loopback_status(port, token, timeout=1.0)
        if status_doc is not None and status_doc.get("handshake_received"):
            final_status = "session_accepted"
            break
        if status_doc is not None and status_doc.get("shutdown_requested"):
            final_status = "failed"
            failure_message = "detached bridge daemon shut down before handshake"
            break
        if proc.poll() is not None:
            final_status = "failed"
            failure_message = "detached bridge daemon exited before handshake"
            break
        if time.monotonic() >= deadline:
            break
        time.sleep(0.08)

    report: dict[str, Any] = {
        "status": final_status,
        "launch_url": launch_url if final_status != "failed" else None,
        "bridge_pid": bridge_pid,
        "port": port if final_status != "failed" else None,
        "platforms_queued": platforms_queued,
    }
    if failure_message:
        report["message"] = failure_message
    _emit_report(report)
    return 1 if final_status == "failed" else 0


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="CollieCut Chrome Draft Publisher loopback bridge & launcher"
    )
    parser.add_argument("--manifest", required=True, help="Path to publish.json")
    parser.add_argument(
        "--platforms",
        default="",
        help="Comma-separated platform IDs to queue (defaults to enabled platforms in manifest)",
    )
    parser.add_argument(
        "--chrome-profile",
        default="",
        help="Optional Chrome --profile-directory value (falls back to COLLIECUT_CHROME_PROFILE)",
    )
    parser.add_argument(
        "--handshake-timeout",
        type=float,
        default=15.0,
        help="Seconds launcher waits for extension POST /handshake before returning (default: 15)",
    )
    parser.add_argument(
        "--idle-timeout",
        type=float,
        default=900.0,
        help="Seconds of inactivity before detached bridge daemon exits (default: 900)",
    )
    parser.add_argument(
        "--no-browser",
        action="store_true",
        help="Skip launching Google Chrome (useful for automated tests)",
    )
    parser.add_argument(
        "--serve",
        action="store_true",
        help="Internal daemon mode: run the loopback HTTP bridge server",
    )
    parser.add_argument("--port", type=int, default=0, help="Internal daemon mode: loopback port (0=ephemeral)")
    parser.add_argument("--ready-file", default="", help="Internal daemon mode: path to write ready JSON")
    parser.add_argument(
        "--launch-info-file",
        default="",
        help="Optional path to write launch URL/PID JSON once daemon is listening",
    )
    parser.add_argument(
        "--extension-dir",
        default="",
        help="Optional override for unpacked Chrome extension directory displayed in /launch",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)
    if args.serve:
        return run_serve_mode(args)
    return run_launcher_mode(args)


if __name__ == "__main__":
    raise SystemExit(main())
