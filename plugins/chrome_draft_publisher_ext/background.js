"use strict";

/**
 * CollieCut Multi-Platform Draft Publisher — MV3 Background Service Worker.
 *
 * Responsibilities:
 * 1. Accept START_SESSION from launch_bridge.js (strictly 127.0.0.1 + token).
 * 2. Fetch GET /session and acknowledge POST /handshake on the local bridge.
 * 3. Persist active session state in chrome.storage.session across SW sleep/wake.
 * 4. Open target creator studio tabs sequentially with staggered serial handoff
 *    (waiting for video injection ack or 10s fallback + 1.5s gap) to protect RAM.
 * 5. Stream local binary files (video/covers) to content scripts over chunked
 *    chrome.runtime.Port connections with backpressure ACKs (avoiding MV3 IPC
 *    message-size limits) and enforce the 500MB auto-injection safety cap.
 * 6. Relay platform status updates to POST /status and broadcast to /launch.
 *
 * HARD SAFETY INVARIANT: This service worker never injects or triggers any
 * final publish / submit click on any creator platform.
 */

const EXTENSION_VERSION = "1.0.0";
const SESSION_STORAGE_KEY = "colliecut_active_publish_session";
const SESSION_TTL_MS = 20 * 60 * 1000; // 20 minutes (aligned with bridge idle timeout)
const FILE_STREAM_PORT_NAME = "colliecut-file-stream";
const MAX_AUTO_INJECT_BYTES = 500 * 1024 * 1024; // 500 MiB
const STREAM_CHUNK_BYTES = 2 * 1024 * 1024; // 2 MiB raw (~2.67 MiB base64)
const INLINE_FETCH_MAX_BYTES = 12 * 1024 * 1024; // 12 MiB cap for sendMessage fallback
const STAGGER_GAP_MS = 1500;
const VIDEO_ACK_TIMEOUT_MS = 10000;

const PLATFORM_STUDIO_URLS = {
  douyin: "https://creator.douyin.com/creator-micro/content/upload",
  xiaohongshu: "https://creator.xiaohongshu.com/publish/publish?from=menu&target=video",
  weixin_channels: "https://channels.weixin.qq.com/platform/post/create",
  bilibili: "https://member.bilibili.com/platform/upload/video/frame",
};

const PHASE1_ADAPTER_PLATFORMS = new Set(["douyin", "xiaohongshu"]);

const TERMINAL_PLATFORM_STATES = new Set([
  "ready_for_review",
  "partial_fallback",
  "failed",
]);

const TERMINAL_OR_HANDOFF_STATES = new Set([
  "login_required",
  ...TERMINAL_PLATFORM_STATES,
]);

const ADOPTABLE_PENDING_STATES = new Set(["queued", "opening"]);

let cachedSession = null;
const videoAckWaiters = new Map(); // key: `${sessionId}:${platform}` -> { resolve, timer }

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function isValidPort(port) {
  const num = Number(port);
  return Number.isInteger(num) && num >= 1 && num <= 65535;
}

function buildBridgeUrl(port, path, token) {
  const sep = path.includes("?") ? "&" : "?";
  return `http://127.0.0.1:${port}${path}${sep}token=${encodeURIComponent(token)}`;
}

function isTrustedBridgeFileUrl(urlStr, session) {
  if (!session || typeof urlStr !== "string") return false;
  try {
    const parsed = new URL(urlStr);
    return (
      parsed.protocol === "http:" &&
      parsed.hostname === "127.0.0.1" &&
      String(parsed.port) === String(session.port) &&
      parsed.pathname.startsWith("/file/")
    );
  } catch (_err) {
    return false;
  }
}

function isSessionExpired(session) {
  if (!session || typeof session !== "object") return true;
  const refTime = Number(session.lastActivityAt || session.startedAt || 0);
  if (!refTime || Number.isNaN(refTime)) return true;
  return Date.now() - refTime > SESSION_TTL_MS;
}

async function clearSession() {
  cachedSession = null;
  for (const [key, waiter] of videoAckWaiters.entries()) {
    clearTimeout(waiter.timer);
    videoAckWaiters.delete(key);
    waiter.resolve("session_cleared");
  }
  try {
    await chrome.storage.session.remove(SESSION_STORAGE_KEY);
  } catch (_err) {
    // Ignore storage removal errors
  }
}

async function loadSession() {
  let session = cachedSession;
  if (!session) {
    try {
      const stored = await chrome.storage.session.get(SESSION_STORAGE_KEY);
      if (stored && stored[SESSION_STORAGE_KEY]) {
        session = stored[SESSION_STORAGE_KEY];
        cachedSession = session;
      }
    } catch (_err) {
      // Ignore storage read errors in restricted contexts
    }
  }
  if (!session) return null;
  if (isSessionExpired(session)) {
    await clearSession();
    return null;
  }
  return session;
}

async function saveSession(session) {
  if (!session) return;
  session.lastActivityAt = Date.now();
  cachedSession = session;
  try {
    await chrome.storage.session.set({ [SESSION_STORAGE_KEY]: session });
  } catch (_err) {
    // Ignore transient storage errors
  }
}

async function postBridgeStatus(session, platform, state, steps, detail) {
  if (!session || !isValidPort(session.port) || !session.token) return;
  const payload = {
    platform: String(platform || ""),
    state: String(state || "prefilling"),
    steps: Array.isArray(steps) ? steps.map((s) => String(s)) : [],
    detail: String(detail || ""),
  };
  session.platformStates = session.platformStates || {};
  session.platformStates[platform] = {
    ...payload,
    updatedAt: Date.now(),
  };
  await saveSession(session);

  if (typeof session.launchTabId === "number") {
    chrome.tabs
      .sendMessage(session.launchTabId, {
        type: "SESSION_STATUS_UPDATE",
        sessionId: session.sessionId,
        platform,
        status: payload,
        platformStates: session.platformStates,
      })
      .catch(() => {});
  }

  try {
    const url = buildBridgeUrl(session.port, "/status", session.token);
    const resp = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    if (resp.status === 403 || resp.status === 404) {
      await clearSession();
    }
  } catch (_err) {
    // Local bridge shut down or became unreachable: clear stale session so future visits aren't hijacked
    await clearSession();
  }
}

function buildPlatformJob(session, platform) {
  if (!session || !platform) return null;
  const manifest = session.manifest || {};
  const platformsMap = manifest.platforms || {};
  const platformSpec = platformsMap[platform] || {};
  return {
    sessionId: session.sessionId,
    platform,
    manifestTitle: manifest.title || "",
    videoInfo: manifest.video || {},
    compliance: manifest.compliance || { passed: true, errors: [], warnings: [] },
    platformSpec,
    files: session.files || {},
    maxAutoInjectBytes: MAX_AUTO_INJECT_BYTES,
  };
}

function resolveVideoAck(sessionId, platform, reason) {
  const key = `${sessionId}:${platform}`;
  const waiter = videoAckWaiters.get(key);
  if (waiter) {
    clearTimeout(waiter.timer);
    videoAckWaiters.delete(key);
    waiter.resolve(reason || "acked");
  }
}

function waitForVideoAckOrTimeout(sessionId, platform, timeoutMs) {
  const key = `${sessionId}:${platform}`;
  if (videoAckWaiters.has(key)) {
    resolveVideoAck(sessionId, platform, "superseded");
  }
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      videoAckWaiters.delete(key);
      resolve("timeout");
    }, timeoutMs);
    videoAckWaiters.set(key, { resolve, timer });
  });
}

async function runSequentialPlatformQueue(session) {
  const queued = Array.isArray(session.platformsQueued) ? session.platformsQueued : [];
  for (let i = 0; i < queued.length; i += 1) {
    const active = await loadSession();
    if (!active || active.sessionId !== session.sessionId) {
      return;
    }
    const platform = queued[i];
    const studioUrl = PLATFORM_STUDIO_URLS[platform];
    if (!studioUrl) {
      await postBridgeStatus(
        active,
        platform,
        "failed",
        ["未识别的平台标识"],
        `不支持的平台: ${platform}`
      );
      const afterUnsupported = await loadSession();
      if (!afterUnsupported || afterUnsupported.sessionId !== session.sessionId) {
        return;
      }
      continue;
    }

    await postBridgeStatus(
      active,
      platform,
      "opening",
      ["正在打开创作者后台标签页"],
      `准备打开 ${platform} 创作后台`
    );

    const beforeCreate = await loadSession();
    if (!beforeCreate || beforeCreate.sessionId !== session.sessionId) {
      return;
    }

    let tab = null;
    try {
      tab = await chrome.tabs.create({
        url: studioUrl,
        active: i === 0,
      });
    } catch (err) {
      const onErrSession = await loadSession();
      if (!onErrSession || onErrSession.sessionId !== session.sessionId) {
        return;
      }
      await postBridgeStatus(
        onErrSession,
        platform,
        "failed",
        ["打开标签页失败"],
        err instanceof Error ? err.message : String(err)
      );
      const afterErr = await loadSession();
      if (!afterErr || afterErr.sessionId !== session.sessionId) {
        return;
      }
      continue;
    }

    const latest = await loadSession();
    if (!latest || latest.sessionId !== session.sessionId) {
      return;
    }
    latest.tabMap = latest.tabMap || {};
    latest.platformTabs = latest.platformTabs || {};
    latest.tabMap[String(tab.id)] = {
      platform,
      videoAcked: false,
      state: "opening",
    };
    latest.platformTabs[platform] = tab.id;
    await saveSession(latest);

    const afterSave = await loadSession();
    if (!afterSave || afterSave.sessionId !== session.sessionId) {
      return;
    }

    if (PHASE1_ADAPTER_PLATFORMS.has(platform)) {
      await waitForVideoAckOrTimeout(afterSave.sessionId, platform, VIDEO_ACK_TIMEOUT_MS);
    } else {
      await postBridgeStatus(
        afterSave,
        platform,
        "partial_fallback",
        ["已打开平台创作页（Phase 1 暂未内置该平台自动预填适配器）"],
        "请使用发布控制台的一键复制按钮完成标题、正文与封面填写"
      );
    }

    const afterPlatform = await loadSession();
    if (!afterPlatform || afterPlatform.sessionId !== session.sessionId) {
      return;
    }

    if (i < queued.length - 1) {
      await sleep(STAGGER_GAP_MS);
    }
  }
}

async function handleStartSession(message, sender) {
  const port = Number(message.port);
  const token = typeof message.token === "string" ? message.token.trim() : "";
  if (!isValidPort(port) || !token) {
    return { ok: false, error: "invalid_bridge_parameters" };
  }

  const existing = await loadSession();
  if (
    existing &&
    Number(existing.port) === port &&
    existing.token === token &&
    existing.handshakeAccepted
  ) {
    if (sender && sender.tab && typeof sender.tab.id === "number") {
      existing.launchTabId = sender.tab.id;
      await saveSession(existing);
    }
    return {
      ok: true,
      alreadyActive: true,
      sessionId: existing.sessionId,
      platformsQueued: existing.platformsQueued,
      platformStates: existing.platformStates || {},
    };
  }

  let sessionDoc = null;
  try {
    const sessionUrl = buildBridgeUrl(port, "/session", token);
    const resp = await fetch(sessionUrl, { cache: "no-store" });
    if (!resp.ok) {
      return { ok: false, error: `bridge_session_http_${resp.status}` };
    }
    sessionDoc = await resp.json();
  } catch (err) {
    return {
      ok: false,
      error: `bridge_session_fetch_failed: ${err instanceof Error ? err.message : String(err)}`,
    };
  }

  try {
    const handshakeUrl = buildBridgeUrl(port, "/handshake", token);
    const hsResp = await fetch(handshakeUrl, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        extension_version: EXTENSION_VERSION,
        capabilities: ["douyin", "xiaohongshu", "chunked_stream", "shadow_hud"],
      }),
    });
    if (!hsResp.ok) {
      return { ok: false, error: `bridge_handshake_http_${hsResp.status}` };
    }
  } catch (err) {
    return {
      ok: false,
      error: `bridge_handshake_failed: ${err instanceof Error ? err.message : String(err)}`,
    };
  }

  const platformsQueued = Array.isArray(sessionDoc.platforms_queued)
    ? sessionDoc.platforms_queued
    : [];

  const now = Date.now();
  const session = {
    sessionId: `${port}-${now}`,
    port,
    token,
    startedAt: now,
    lastActivityAt: now,
    handshakeAccepted: true,
    launchTabId: sender && sender.tab ? sender.tab.id : null,
    manifest: sessionDoc.manifest || {},
    platformsQueued,
    files: sessionDoc.files || {},
    tabMap: {},
    platformTabs: {},
    platformStates: {},
  };

  for (const plat of platformsQueued) {
    session.platformStates[plat] = {
      platform: plat,
      state: "queued",
      steps: [],
      detail: "已加入串行预填队列",
      updatedAt: Date.now(),
    };
  }

  await saveSession(session);

  // Start staggered tab creation asynchronously so launch_bridge.js gets immediate ACK
  runSequentialPlatformQueue(session).catch(() => {});

  return {
    ok: true,
    sessionId: session.sessionId,
    platformsQueued,
    platformStates: session.platformStates,
  };
}

async function resolveBridgeFileDescriptor(session, kind, ratio) {
  const files = (session && session.files) || {};
  if (kind === "video") {
    const url = files.video_url;
    if (!isTrustedBridgeFileUrl(url, session)) {
      return { ok: false, code: "FILE_NOT_AVAILABLE", error: "视频地址不可用" };
    }
    const sizeBytes = Number(files.video_size_bytes || 0);
    if (sizeBytes > MAX_AUTO_INJECT_BYTES) {
      return {
        ok: false,
        code: "FILE_TOO_LARGE",
        sizeBytes,
        maxBytes: MAX_AUTO_INJECT_BYTES,
        error: "视频体积超过 500MB 安全上限，已跳过自动注入以防浏览器内存溢出",
      };
    }
    return {
      ok: true,
      url,
      filename: files.video_filename || "video.mp4",
      mimeType: "video/mp4",
      expectedSizeBytes: sizeBytes,
    };
  }

  if (kind === "cover") {
    const covers = files.covers || {};
    const requestedRatio = String(ratio || "").trim();
    const candidates = [
      requestedRatio,
      requestedRatio.replace(":", "x"),
      requestedRatio.replace("x", ":"),
      ...Object.keys(covers),
    ].filter(Boolean);

    let matchedKey = null;
    for (const key of candidates) {
      if (covers[key] && isTrustedBridgeFileUrl(covers[key], session)) {
        matchedKey = key;
        break;
      }
    }
    if (!matchedKey) {
      return { ok: false, code: "COVER_NOT_AVAILABLE", error: "未找到可用封面文件" };
    }
    const safeSlug = matchedKey.replace(/[^A-Za-z0-9_-]/g, "_");
    return {
      ok: true,
      url: covers[matchedKey],
      filename: `cover_${safeSlug}.jpg`,
      mimeType: "image/jpeg",
      expectedSizeBytes: 0,
    };
  }

  return { ok: false, code: "INVALID_KIND", error: `不支持的文件类型: ${kind}` };
}

function uint8ToBase64(bytes) {
  let binary = "";
  const sliceSize = 0x4000;
  for (let i = 0; i < bytes.length; i += sliceSize) {
    const sub = bytes.subarray(i, i + sliceSize);
    binary += String.fromCharCode.apply(null, sub);
  }
  return btoa(binary);
}

function takeExactBytes(chunks, count) {
  const out = new Uint8Array(count);
  let written = 0;
  while (written < count && chunks.length > 0) {
    const head = chunks[0];
    const needed = count - written;
    if (head.byteLength <= needed) {
      out.set(head, written);
      written += head.byteLength;
      chunks.shift();
    } else {
      out.set(head.subarray(0, needed), written);
      chunks[0] = head.subarray(needed);
      written += needed;
    }
  }
  return out;
}

async function handleInlineFetchBridgeFile(message) {
  const session = await loadSession();
  if (!session) {
    return { ok: false, error: "no_active_session" };
  }
  const desc = await resolveBridgeFileDescriptor(session, message.kind, message.ratio);
  if (!desc.ok) return desc;

  if (desc.expectedSizeBytes > INLINE_FETCH_MAX_BYTES) {
    return {
      ok: false,
      useStream: true,
      code: "USE_CHUNKED_STREAM",
      error: "文件较大，请通过分片流通道传输",
    };
  }

  try {
    const resp = await fetch(desc.url, { cache: "no-store" });
    if (!resp.ok) {
      return { ok: false, error: `bridge_file_http_${resp.status}` };
    }
    const contentLength = Number(resp.headers.get("Content-Length") || 0);
    if (contentLength > INLINE_FETCH_MAX_BYTES) {
      return {
        ok: false,
        useStream: true,
        code: "USE_CHUNKED_STREAM",
        error: "文件超过单次消息阈值，请使用分片流通道",
      };
    }
    const buf = await resp.arrayBuffer();
    if (buf.byteLength > INLINE_FETCH_MAX_BYTES) {
      return {
        ok: false,
        useStream: true,
        code: "USE_CHUNKED_STREAM",
        error: "文件超过单次消息阈值，请使用分片流通道",
      };
    }
    const bytes = new Uint8Array(buf);
    const mimeType = resp.headers.get("Content-Type") || desc.mimeType;
    const headerFilename = resp.headers.get("X-Filename");
    const filename = headerFilename ? decodeURIComponent(headerFilename) : desc.filename;
    return {
      ok: true,
      filename,
      mimeType,
      sizeBytes: bytes.byteLength,
      base64: uint8ToBase64(bytes),
    };
  } catch (err) {
    return {
      ok: false,
      error: `bridge_file_fetch_failed: ${err instanceof Error ? err.message : String(err)}`,
    };
  }
}

function attachFileStreamPort(port) {
  let disconnected = false;
  let activeController = null;
  let pendingAckResolver = null;

  port.onDisconnect.addListener(() => {
    disconnected = true;
    if (activeController) {
      try {
        activeController.abort();
      } catch (_err) {}
    }
    if (pendingAckResolver) {
      const resolve = pendingAckResolver;
      pendingAckResolver = null;
      resolve(false);
    }
  });

  function waitForChunkAck() {
    if (disconnected) return Promise.resolve(false);
    return new Promise((resolve) => {
      pendingAckResolver = resolve;
    });
  }

  port.onMessage.addListener(async (msg) => {
    if (!msg || typeof msg !== "object") return;

    if (msg.type === "FILE_CHUNK_ACK") {
      if (pendingAckResolver) {
        const resolve = pendingAckResolver;
        pendingAckResolver = null;
        resolve(true);
      }
      return;
    }

    if (msg.type !== "FETCH_BRIDGE_FILE") return;

    const session = await loadSession();
    if (!session) {
      if (!disconnected) {
        port.postMessage({
          type: "FILE_ERROR",
          code: "NO_SESSION",
          error: "当前没有活跃的 CollieCut 发布会话",
        });
      }
      return;
    }

    if (msg.sessionId && msg.sessionId !== session.sessionId) {
      if (!disconnected) {
        port.postMessage({
          type: "FILE_ERROR",
          code: "SESSION_MISMATCH",
          error: "发布会话已更新，请刷新后重试",
        });
      }
      return;
    }

    const desc = await resolveBridgeFileDescriptor(session, msg.kind, msg.ratio);
    if (!desc.ok) {
      if (!disconnected) {
        port.postMessage({
          type: "FILE_ERROR",
          code: desc.code || "FILE_ERROR",
          sizeBytes: desc.sizeBytes || 0,
          maxBytes: desc.maxBytes || MAX_AUTO_INJECT_BYTES,
          error: desc.error || "无法读取本地素材文件",
        });
      }
      return;
    }

    activeController = new AbortController();
    try {
      const resp = await fetch(desc.url, {
        cache: "no-store",
        signal: activeController.signal,
      });
      if (!resp.ok) {
        throw new Error(`HTTP ${resp.status}`);
      }

      const contentLength = Number(
        resp.headers.get("Content-Length") || desc.expectedSizeBytes || 0
      );
      if (msg.kind === "video" && contentLength > MAX_AUTO_INJECT_BYTES) {
        if (!disconnected) {
          port.postMessage({
            type: "FILE_ERROR",
            code: "FILE_TOO_LARGE",
            sizeBytes: contentLength,
            maxBytes: MAX_AUTO_INJECT_BYTES,
            error: "视频体积超过 500MB 安全上限，已跳过自动注入以防浏览器内存溢出",
          });
        }
        return;
      }

      const mimeType = resp.headers.get("Content-Type") || desc.mimeType;
      const headerName = resp.headers.get("X-Filename");
      let filename = desc.filename;
      if (headerName) {
        try {
          filename = decodeURIComponent(headerName);
        } catch (_e) {
          filename = headerName;
        }
      }

      if (!disconnected) {
        port.postMessage({
          type: "FILE_START",
          ok: true,
          filename,
          mimeType,
          totalBytes: contentLength,
        });
      }

      let totalSent = 0;
      let chunkIndex = 0;

      if (resp.body && typeof resp.body.getReader === "function") {
        const reader = resp.body.getReader();
        const pendingChunks = [];
        let pendingBytes = 0;

        while (!disconnected) {
          const { done, value } = await reader.read();
          if (value && value.byteLength > 0) {
            pendingChunks.push(value);
            pendingBytes += value.byteLength;
          }

          while (pendingBytes >= STREAM_CHUNK_BYTES && !disconnected) {
            const slice = takeExactBytes(pendingChunks, STREAM_CHUNK_BYTES);
            pendingBytes -= slice.byteLength;
            totalSent += slice.byteLength;
            if (msg.kind === "video" && totalSent > MAX_AUTO_INJECT_BYTES) {
              try {
                await reader.cancel();
              } catch (_e) {}
              throw new Error("FILE_TOO_LARGE");
            }
            const ackPromise = waitForChunkAck();
            port.postMessage({
              type: "FILE_CHUNK",
              index: chunkIndex,
              byteLength: slice.byteLength,
              base64: uint8ToBase64(slice),
            });
            chunkIndex += 1;
            const ackOk = await ackPromise;
            if (!ackOk) return;
          }

          if (done) break;
        }

        if (pendingBytes > 0 && !disconnected) {
          const slice = takeExactBytes(pendingChunks, pendingBytes);
          pendingBytes = 0;
          totalSent += slice.byteLength;
          if (msg.kind === "video" && totalSent > MAX_AUTO_INJECT_BYTES) {
            throw new Error("FILE_TOO_LARGE");
          }
          const ackPromise = waitForChunkAck();
          port.postMessage({
            type: "FILE_CHUNK",
            index: chunkIndex,
            byteLength: slice.byteLength,
            base64: uint8ToBase64(slice),
          });
          chunkIndex += 1;
          const ackOk = await ackPromise;
          if (!ackOk) return;
        }
      } else {
        const allBytes = new Uint8Array(await resp.arrayBuffer());
        if (msg.kind === "video" && allBytes.byteLength > MAX_AUTO_INJECT_BYTES) {
          throw new Error("FILE_TOO_LARGE");
        }
        for (let offset = 0; offset < allBytes.length && !disconnected; offset += STREAM_CHUNK_BYTES) {
          const slice = allBytes.subarray(offset, offset + STREAM_CHUNK_BYTES);
          totalSent += slice.byteLength;
          if (msg.kind === "video" && totalSent > MAX_AUTO_INJECT_BYTES) {
            throw new Error("FILE_TOO_LARGE");
          }
          const ackPromise = waitForChunkAck();
          port.postMessage({
            type: "FILE_CHUNK",
            index: chunkIndex,
            byteLength: slice.byteLength,
            base64: uint8ToBase64(slice),
          });
          chunkIndex += 1;
          const ackOk = await ackPromise;
          if (!ackOk) return;
        }
      }

      if (!disconnected) {
        port.postMessage({
          type: "FILE_END",
          ok: true,
          totalBytes: totalSent,
          chunkCount: chunkIndex,
        });
      }
    } catch (err) {
      if (!disconnected) {
        const isTooLarge = err instanceof Error && err.message === "FILE_TOO_LARGE";
        port.postMessage({
          type: "FILE_ERROR",
          code: isTooLarge ? "FILE_TOO_LARGE" : "FETCH_FAILED",
          error: isTooLarge
            ? "视频体积超过 500MB 安全上限，已跳过自动注入"
            : `本地素材读取失败: ${err instanceof Error ? err.message : String(err)}`,
        });
      }
    } finally {
      activeController = null;
    }
  });
}

chrome.runtime.onConnect.addListener((port) => {
  if (port && port.name === FILE_STREAM_PORT_NAME) {
    attachFileStreamPort(port);
  }
});

chrome.tabs.onUpdated.addListener(async (tabId, changeInfo) => {
  if (changeInfo.status !== "complete") return;
  const session = await loadSession();
  if (!session || !session.tabMap) return;
  const entry = session.tabMap[String(tabId)];
  if (!entry || !PHASE1_ADAPTER_PLATFORMS.has(entry.platform)) return;

  const job = buildPlatformJob(session, entry.platform);
  if (!job) return;
  chrome.tabs
    .sendMessage(tabId, {
      type: "PLATFORM_JOB",
      job,
    })
    .catch(() => {
      // Content script may still be initializing or will pull via PLATFORM_JOB request
    });
});

chrome.tabs.onRemoved.addListener(async (tabId) => {
  const session = await loadSession();
  if (!session || !session.tabMap) return;
  const entry = session.tabMap[String(tabId)];
  if (entry) {
    resolveVideoAck(session.sessionId, entry.platform, "tab_closed");
    delete session.tabMap[String(tabId)];
    await saveSession(session);
  }
});

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (!message || typeof message !== "object") return false;

  (async () => {
    switch (message.type) {
      case "START_SESSION": {
        const res = await handleStartSession(message, sender);
        sendResponse(res);
        return;
      }

      case "END_SESSION": {
        const current = await loadSession();
        if (current) {
          const matchesPort = message.port == null || Number(message.port) === Number(current.port);
          const matchesToken = !message.token || message.token === current.token;
          if (matchesPort && matchesToken) {
            await clearSession();
          }
        } else {
          await clearSession();
        }
        sendResponse({ ok: true, cleared: true });
        return;
      }

      case "PLATFORM_JOB":
      case "REQUEST_PLATFORM_JOB": {
        const session = await loadSession();
        if (!session) {
          sendResponse({ ok: false, reason: "no_active_session" });
          return;
        }
        const tabId = sender && sender.tab ? sender.tab.id : null;
        const requestedPlatform = typeof message.platform === "string" ? message.platform : "";
        let platform = null;

        if (tabId !== null && session.tabMap && session.tabMap[String(tabId)]) {
          platform = session.tabMap[String(tabId)].platform;
        } else if (
          requestedPlatform &&
          Array.isArray(session.platformsQueued) &&
          session.platformsQueued.includes(requestedPlatform)
        ) {
          const platState = String(
            (session.platformStates &&
              session.platformStates[requestedPlatform] &&
              session.platformStates[requestedPlatform].state) ||
              "queued"
          );
          const existingTabId =
            session.platformTabs && typeof session.platformTabs[requestedPlatform] === "number"
              ? session.platformTabs[requestedPlatform]
              : null;
          let existingTabAlive = false;
          if (existingTabId !== null) {
            try {
              const tabInfo = await chrome.tabs.get(existingTabId);
              existingTabAlive = Boolean(tabInfo && tabInfo.id === existingTabId);
            } catch (_err) {
              existingTabAlive = false;
            }
          }

          // Only adopt an unmapped tab when awaiting login recovery, or when the platform
          // is still pending/opening and has no live mapped tab (never hijack after completion).
          const canAdopt =
            !TERMINAL_PLATFORM_STATES.has(platState) &&
            (platState === "login_required" ||
              (!existingTabAlive && ADOPTABLE_PENDING_STATES.has(platState)));

          if (canAdopt) {
            platform = requestedPlatform;
            if (tabId !== null) {
              session.tabMap = session.tabMap || {};
              session.platformTabs = session.platformTabs || {};
              session.tabMap[String(tabId)] = {
                platform,
                videoAcked: false,
                state: "prefilling",
              };
              session.platformTabs[platform] = tabId;
              await saveSession(session);
            }
          }
        }

        if (!platform) {
          sendResponse({ ok: false, reason: "tab_not_in_session" });
          return;
        }

        sendResponse({
          ok: true,
          job: buildPlatformJob(session, platform),
        });
        return;
      }

      case "REPORT_STATUS": {
        const session = await loadSession();
        if (!session) {
          sendResponse({ ok: false, error: "no_active_session" });
          return;
        }
        const platform = String(message.platform || "");
        const state = String(message.state || "prefilling");
        const steps = Array.isArray(message.steps) ? message.steps : [];
        const detail = String(message.detail || "");

        if (sender && sender.tab && session.tabMap && session.tabMap[String(sender.tab.id)]) {
          session.tabMap[String(sender.tab.id)].state = state;
          if (message.videoInjected) {
            session.tabMap[String(sender.tab.id)].videoAcked = true;
          }
        }

        await postBridgeStatus(session, platform, state, steps, detail);

        if (message.videoInjected || TERMINAL_OR_HANDOFF_STATES.has(state)) {
          resolveVideoAck(session.sessionId, platform, state);
        }

        sendResponse({ ok: true });
        return;
      }

      case "RETRY_PREFILL": {
        const session = await loadSession();
        if (!session) {
          sendResponse({ ok: false, error: "no_active_session" });
          return;
        }
        const platform = String(message.platform || "");
        const job = buildPlatformJob(session, platform);
        if (!job) {
          sendResponse({ ok: false, error: "platform_not_found" });
          return;
        }

        // If triggered from the platform tab itself, return fresh job directly.
        if (sender && sender.tab && typeof sender.tab.id === "number") {
          session.tabMap = session.tabMap || {};
          session.tabMap[String(sender.tab.id)] = {
            platform,
            videoAcked: false,
            state: "prefilling",
          };
          await saveSession(session);
          sendResponse({ ok: true, job });
          return;
        }

        const targetTabId = session.platformTabs && session.platformTabs[platform];
        if (typeof targetTabId === "number") {
          await chrome.tabs.sendMessage(targetTabId, { type: "RETRY_PREFILL", job }).catch(() => {});
          sendResponse({ ok: true, forwarded: true });
          return;
        }

        sendResponse({ ok: false, error: "target_tab_not_found" });
        return;
      }

      case "FETCH_BRIDGE_FILE": {
        const res = await handleInlineFetchBridgeFile(message);
        sendResponse(res);
        return;
      }

      default: {
        sendResponse({ ok: false, error: "unknown_message_type" });
      }
    }
  })().catch((err) => {
    try {
      sendResponse({
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      });
    } catch (_e) {}
  });

  return true; // keep sendResponse channel open for async handler
});
