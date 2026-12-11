"use strict";

/**
 * CollieCut Launch Bridge Content Script (injected ONLY on http://127.0.0.1/*).
 *
 * Detects `<meta name="colliecut-bridge" data-port="..." data-token="...">` rendered by
 * `chrome_publish_bridge.py /launch`, immediately sends `START_SESSION` to `background.js`,
 * and reflects live extension takeover and platform status updates into the `/launch` page.
 */

(function initCollieCutLaunchBridge() {
  if (window.__colliecutLaunchBridgeInit) return;
  if (window.location.hostname !== "127.0.0.1") return;

  const meta = document.querySelector('meta[name="colliecut-bridge"]');
  if (!meta) return;

  const port = (meta.getAttribute("data-port") || "").trim();
  const token = (meta.getAttribute("data-token") || "").trim();
  if (!port || !token) return;
  if (window.location.port && String(window.location.port) !== String(port)) return;

  window.__colliecutLaunchBridgeInit = true;

  const PLATFORM_LABELS = {
    douyin: "抖音 Douyin",
    xiaohongshu: "小红书 Xiaohongshu",
    weixin_channels: "微信视频号 Weixin Channels",
    bilibili: "哔哩哔哩 Bilibili",
  };

  function updateBanner(connected, text) {
    const bannerEl = document.getElementById("banner");
    const bannerTextEl = document.getElementById("banner-text");
    const setupGuideEl = document.getElementById("setup-guide");
    if (bannerEl) {
      bannerEl.classList.toggle("connected", Boolean(connected));
    }
    if (bannerTextEl && text) {
      bannerTextEl.textContent = text;
    }
    if (setupGuideEl && connected) {
      setupGuideEl.style.display = "none";
    }
  }

  function renderLivePlatformStates(platformStates) {
    const statusGridEl = document.getElementById("status-grid");
    if (!statusGridEl || !platformStates || typeof platformStates !== "object") return;

    const keys = Object.keys(platformStates);
    if (keys.length === 0) return;

    statusGridEl.textContent = "";
    for (const plat of keys) {
      const info = platformStates[plat] || {};
      const card = document.createElement("div");
      card.className = "card";

      const title = document.createElement("h3");
      title.textContent = PLATFORM_LABELS[plat] || plat;
      card.appendChild(title);

      const pill = document.createElement("div");
      const stateStr = String(info.state || "queued");
      pill.className = "status-pill " + stateStr;
      pill.textContent = stateStr;
      card.appendChild(pill);

      if (info.detail) {
        const detail = document.createElement("div");
        detail.className = "detail";
        detail.textContent = String(info.detail);
        card.appendChild(detail);
      }

      if (Array.isArray(info.steps) && info.steps.length > 0) {
        const ul = document.createElement("ul");
        ul.className = "steps";
        for (const step of info.steps) {
          const li = document.createElement("li");
          li.textContent = String(step);
          ul.appendChild(li);
        }
        card.appendChild(ul);
      }

      statusGridEl.appendChild(card);
    }
  }

  let endSessionSent = false;
  function notifyEndSession() {
    if (endSessionSent) return;
    endSessionSent = true;
    try {
      chrome.runtime.sendMessage(
        {
          type: "END_SESSION",
          port: Number(port),
          token,
        },
        () => {
          void chrome.runtime.lastError;
        }
      );
    } catch (_err) {}
  }

  const shutdownBtn = document.getElementById("shutdown-btn");
  if (shutdownBtn) {
    shutdownBtn.addEventListener("click", notifyEndSession);
  }

  const bannerElForObserver = document.getElementById("banner");
  if (bannerElForObserver && typeof MutationObserver !== "undefined") {
    const observer = new MutationObserver(() => {
      if (bannerElForObserver.classList.contains("closed")) {
        notifyEndSession();
        observer.disconnect();
      }
    });
    observer.observe(bannerElForObserver, { attributes: true, attributeFilter: ["class"] });
  }

  chrome.runtime.onMessage.addListener((message) => {
    if (!message || typeof message !== "object") return;
    if (message.type === "SESSION_STATUS_UPDATE") {
      updateBanner(
        true,
        "CollieCut Chrome 扩展已接管，正在自动填充各平台草稿（完成后请人工复核并手动点击发布）"
      );
      if (message.platformStates) {
        renderLivePlatformStates(message.platformStates);
      }
    }
  });

  updateBanner(false, "检测到 CollieCut Chrome 扩展，正在与本地桥接服务握手…");

  chrome.runtime.sendMessage(
    {
      type: "START_SESSION",
      port: Number(port),
      token,
      origin: window.location.origin,
    },
    (response) => {
      if (chrome.runtime.lastError) {
        updateBanner(
          false,
          `CollieCut 扩展通信失败（${chrome.runtime.lastError.message}），请刷新页面或使用下方一键复制`
        );
        return;
      }
      if (!response || !response.ok) {
        const errText = (response && response.error) || "unknown_error";
        updateBanner(
          false,
          `CollieCut 扩展接管失败（${errText}），请检查桥接服务或使用下方一键复制`
        );
        return;
      }
      updateBanner(
        true,
        "CollieCut Chrome 扩展已接管，正在按序打开各平台创作后台并预填草稿（绝不自动点击最终发布）"
      );
      if (response.platformStates) {
        renderLivePlatformStates(response.platformStates);
      }
    }
  );
})();
