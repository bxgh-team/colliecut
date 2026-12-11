"use strict";

/**
 * CollieCut Shared Adapter Utilities (`window.CollieCutCommon`).
 *
 * Provides resilient Shadow-DOM-aware selectors, DataTransfer file injection,
 * React/Vue/contenteditable input filling, login redirect detection, and
 * chunked Port-based binary streaming from `background.js`.
 *
 * HARD SAFETY INVARIANT: Never queries or clicks any creator studio publish/submit button.
 */

(function initCollieCutCommon() {
  if (window.CollieCutCommon) return;

  const FILE_STREAM_PORT_NAME = "colliecut-file-stream";
  const MAX_AUTO_INJECT_BYTES = 500 * 1024 * 1024;

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  function isElementVisible(el) {
    if (!el || !(el instanceof Element)) return false;
    const style = window.getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }

  /**
   * Queries `selector` across light DOM and any open Shadow DOMs under `root`.
   */
  function querySelectorDeep(selector, root, visibleOnly) {
    const start = root || document;
    const visited = new Set();
    const queue = [start];

    while (queue.length > 0) {
      const node = queue.shift();
      if (!node || visited.has(node)) continue;
      visited.add(node);

      if (typeof node.querySelectorAll === "function") {
        let matches = [];
        try {
          matches = Array.from(node.querySelectorAll(selector));
        } catch (_err) {
          matches = [];
        }
        for (const el of matches) {
          if (el.id === "colliecut-publish-hud-host") continue;
          if (!visibleOnly || isElementVisible(el)) {
            return el;
          }
        }

        // Enqueue open shadow roots (skipping CollieCut's own HUD host)
        let children = [];
        try {
          children = Array.from(node.querySelectorAll("*"));
        } catch (_err) {
          children = [];
        }
        for (const child of children) {
          if (child.id === "colliecut-publish-hud-host") continue;
          if (child.shadowRoot && !visited.has(child.shadowRoot)) {
            queue.push(child.shadowRoot);
          }
        }
      }
    }
    return null;
  }

  /**
   * Waits for the first matching element from a priority list of CSS selectors
   * (with open Shadow DOM fallback). Resolves to the Element or `null` on timeout.
   */
  function waitForSelector(selectors, timeoutMs, options) {
    const list = Array.isArray(selectors) ? selectors : [selectors];
    const timeout = typeof timeoutMs === "number" && timeoutMs >= 0 ? timeoutMs : 15000;
    const opts = options || {};
    const root = opts.root || document;
    const visibleOnly = Boolean(opts.visibleOnly);

    const findNow = () => {
      for (const sel of list) {
        if (!sel || typeof sel !== "string") continue;
        const found = querySelectorDeep(sel, root, visibleOnly);
        if (found) return found;
      }
      return null;
    };

    const immediate = findNow();
    if (immediate) return Promise.resolve(immediate);

    return new Promise((resolve) => {
      let settled = false;
      let observer = null;
      let intervalId = null;
      let timeoutId = null;

      const finish = (el) => {
        if (settled) return;
        settled = true;
        if (observer) {
          try {
            observer.disconnect();
          } catch (_err) {}
        }
        if (intervalId) clearInterval(intervalId);
        if (timeoutId) clearTimeout(timeoutId);
        resolve(el || null);
      };

      const check = () => {
        const hit = findNow();
        if (hit) finish(hit);
      };

      try {
        observer = new MutationObserver(check);
        observer.observe(root === document ? document.documentElement || document : root, {
          childList: true,
          subtree: true,
          attributes: true,
        });
      } catch (_err) {
        // Fallback polling interval covers environments where MutationObserver fails
      }

      intervalId = setInterval(check, 250);
      timeoutId = setTimeout(() => finish(null), timeout);
    });
  }

  /**
   * Injects a Blob as a File into an `<input type="file">` element using
   * `new DataTransfer()` and dispatches bubbling `input` + `change` events.
   */
  function injectFileToInput(inputEl, blob, filename, mimeType) {
    if (!inputEl || inputEl.tagName !== "INPUT" || inputEl.type !== "file") {
      return { ok: false, error: "target element is not <input type=\"file\">" };
    }
    if (!blob) {
      return { ok: false, error: "missing file blob" };
    }

    try {
      const resolvedType = mimeType || blob.type || "application/octet-stream";
      const file = new File([blob], filename || "upload.bin", {
        type: resolvedType,
        lastModified: Date.now(),
      });
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(file);
      inputEl.files = dataTransfer.files;

      inputEl.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
      inputEl.dispatchEvent(new Event("change", { bubbles: true, composed: true }));

      if (!inputEl.files || inputEl.files.length === 0) {
        return { ok: false, error: "input.files remained empty after DataTransfer assignment" };
      }
      return { ok: true, fileCount: inputEl.files.length };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  /**
   * Sets text on React/Vue controlled `<input>`, `<textarea>`, or `contenteditable`
   * rich editors so framework state stores update cleanly.
   */
  function setFrameworkInputValue(el, text) {
    if (!el) return { ok: false, error: "target element is null" };
    const value = String(text == null ? "" : text);

    try {
      const tag = (el.tagName || "").toUpperCase();
      if (tag === "INPUT" || tag === "TEXTAREA") {
        el.focus();
        const prevVal = el.value;
        const proto =
          tag === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
        const descriptor = Object.getOwnPropertyDescriptor(proto, "value");
        if (descriptor && typeof descriptor.set === "function") {
          descriptor.set.call(el, value);
        } else {
          el.value = value;
        }
        // Notify React 16/17/18 internal _valueTracker so synthetic onChange fires
        if (el._valueTracker && typeof el._valueTracker.setValue === "function") {
          el._valueTracker.setValue(prevVal === value ? "" : prevVal);
        }

        el.dispatchEvent(
          new InputEvent("input", {
            bubbles: true,
            composed: true,
            inputType: "insertText",
            data: value,
          })
        );
        el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
        return { ok: true, valueLength: (el.value || "").length };
      }

      if (el.isContentEditable || el.getAttribute("contenteditable") === "true") {
        el.focus();
        const selection = window.getSelection();
        if (selection) {
          const range = document.createRange();
          range.selectNodeContents(el);
          selection.removeAllRanges();
          selection.addRange(range);
        }

        let inserted = false;
        try {
          inserted = document.execCommand("insertText", false, value);
        } catch (_err) {
          inserted = false;
        }

        const currentText = (el.innerText || el.textContent || "").trim();
        const expectedTrim = value.trim();
        if (!inserted || (expectedTrim && !currentText.includes(expectedTrim.slice(0, 12)))) {
          el.textContent = value;
          el.dispatchEvent(
            new InputEvent("beforeinput", {
              bubbles: true,
              composed: true,
              inputType: "insertText",
              data: value,
            })
          );
          el.dispatchEvent(
            new InputEvent("input", {
              bubbles: true,
              composed: true,
              inputType: "insertText",
              data: value,
            })
          );
          el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
        }
        return { ok: true, valueLength: (el.textContent || "").length };
      }

      return { ok: false, error: `unsupported input element <${tag.toLowerCase()}>` };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  /**
   * Detects whether the current page URL (or optional login DOM patterns) indicates
   * an unauthenticated / QR-login redirect.
   */
  function isLoginRedirect(url, loginPatterns, domHints) {
    const targetUrl = String(url || window.location.href || "").toLowerCase();
    const patterns =
      Array.isArray(loginPatterns) && loginPatterns.length > 0
        ? loginPatterns
        : ["/login", "/passport", "passport.", "signin", "qrcode", "sso"];

    for (const pat of patterns) {
      if (pat instanceof RegExp) {
        if (pat.test(targetUrl)) return true;
      } else if (typeof pat === "string" && pat.trim()) {
        if (targetUrl.includes(pat.trim().toLowerCase())) return true;
      }
    }

    if (Array.isArray(domHints)) {
      for (const sel of domHints) {
        if (querySelectorDeep(sel, document, true)) {
          return true;
        }
      }
    }
    return false;
  }

  function base64ToUint8Array(base64) {
    const binary = atob(base64);
    const len = binary.length;
    const out = new Uint8Array(len);
    for (let i = 0; i < len; i += 1) {
      out[i] = binary.charCodeAt(i);
    }
    return out;
  }

  /**
   * Streams a whitelisted file (video or cover) from `background.js` over a chunked
   * `chrome.runtime.connect` Port with per-chunk backpressure ACKs, avoiding MV3
   * single-message IPC limits.
   */
  function fetchBridgeFile(options) {
    const opts = options || {};
    return new Promise((resolve, reject) => {
      let port = null;
      try {
        port = chrome.runtime.connect({ name: FILE_STREAM_PORT_NAME });
      } catch (err) {
        reject(err);
        return;
      }

      let settled = false;
      let filename = opts.kind === "cover" ? "cover.jpg" : "video.mp4";
      let mimeType = opts.kind === "cover" ? "image/jpeg" : "video/mp4";
      let totalBytes = 0;
      let receivedBytes = 0;
      const parts = [];

      const fail = (errObj) => {
        if (settled) return;
        settled = true;
        parts.length = 0;
        try {
          port.disconnect();
        } catch (_e) {}
        const error = new Error(errObj.error || "bridge file transfer failed");
        error.code = errObj.code || "TRANSFER_ERROR";
        error.sizeBytes = errObj.sizeBytes || 0;
        reject(error);
      };

      port.onDisconnect.addListener(() => {
        if (!settled) {
          const msg =
            (chrome.runtime && chrome.runtime.lastError && chrome.runtime.lastError.message) ||
            "file stream port disconnected unexpectedly";
          fail({ code: "PORT_DISCONNECTED", error: msg });
        }
      });

      port.onMessage.addListener((msg) => {
        if (!msg || typeof msg !== "object" || settled) return;

        if (msg.type === "FILE_START") {
          filename = msg.filename || filename;
          mimeType = msg.mimeType || mimeType;
          totalBytes = Number(msg.totalBytes || 0);
          if (typeof opts.onProgress === "function") {
            opts.onProgress({ receivedBytes: 0, totalBytes, percent: 0 });
          }
          return;
        }

        if (msg.type === "FILE_CHUNK") {
          try {
            const bytes = base64ToUint8Array(msg.base64 || "");
            parts.push(new Blob([bytes]));
            receivedBytes += bytes.byteLength;
            if (typeof opts.onProgress === "function") {
              const percent = totalBytes > 0 ? Math.min(99, (receivedBytes / totalBytes) * 100) : 50;
              opts.onProgress({ receivedBytes, totalBytes, percent });
            }
            port.postMessage({ type: "FILE_CHUNK_ACK", index: msg.index });
          } catch (err) {
            fail({
              code: "DECODE_ERROR",
              error: err instanceof Error ? err.message : String(err),
            });
          }
          return;
        }

        if (msg.type === "FILE_END") {
          settled = true;
          const blob = new Blob(parts, { type: mimeType });
          parts.length = 0;
          if (typeof opts.onProgress === "function") {
            opts.onProgress({
              receivedBytes: blob.size,
              totalBytes: totalBytes || blob.size,
              percent: 100,
            });
          }
          try {
            port.disconnect();
          } catch (_e) {}
          resolve({
            blob,
            filename,
            mimeType,
            sizeBytes: blob.size,
          });
          return;
        }

        if (msg.type === "FILE_ERROR") {
          fail(msg);
        }
      });

      port.postMessage({
        type: "FETCH_BRIDGE_FILE",
        kind: opts.kind,
        ratio: opts.ratio || "",
        sessionId: opts.sessionId || "",
      });
    });
  }

  function copyToClipboard(text) {
    const str = String(text == null ? "" : text);
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      return navigator.clipboard.writeText(str).then(
        () => true,
        () => {
          const ta = document.createElement("textarea");
          ta.value = str;
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          (document.body || document.documentElement).appendChild(ta);
          ta.select();
          let ok = false;
          try {
            ok = document.execCommand("copy");
          } catch (_e) {
            ok = false;
          }
          ta.remove();
          return ok;
        }
      );
    }
    return Promise.resolve(false);
  }

  function triggerDownload(blob, filename) {
    const url = URL.createObjectURL(blob);
    const downloadAnchor = document.createElement("a");
    downloadAnchor.href = url;
    downloadAnchor.download = filename || "cover.jpg";
    downloadAnchor.style.display = "none";
    (document.body || document.documentElement).appendChild(downloadAnchor);
    downloadAnchor.click();
    downloadAnchor.remove();
    setTimeout(() => URL.revokeObjectURL(url), 5000);
  }

  function formatTagsLine(tags) {
    if (!Array.isArray(tags)) return "";
    return tags
      .map((t) => String(t || "").trim())
      .filter(Boolean)
      .map((t) => (t.startsWith("#") ? t : `#${t}`))
      .join(" ");
  }

  function buildDescriptionWithTags(description, tags) {
    const desc = String(description || "").trim();
    const list = Array.isArray(tags)
      ? tags
          .map((t) => String(t || "").trim())
          .filter(Boolean)
          .map((t) => (t.startsWith("#") ? t : `#${t}`))
      : [];
    const missing = list.filter((tag) => !desc.includes(tag));
    if (missing.length === 0) return desc;
    return desc ? `${desc}\n\n${missing.join(" ")}` : missing.join(" ");
  }

  function sendRuntimeMessage(payload) {
    return new Promise((resolve) => {
      try {
        chrome.runtime.sendMessage(payload, (response) => {
          if (chrome.runtime.lastError) {
            resolve({ ok: false, error: chrome.runtime.lastError.message });
            return;
          }
          resolve(response || { ok: false });
        });
      } catch (err) {
        resolve({ ok: false, error: err instanceof Error ? err.message : String(err) });
      }
    });
  }

  function requestPlatformJob(platform) {
    return sendRuntimeMessage({
      type: "PLATFORM_JOB",
      action: "request",
      platform,
    });
  }

  function requestRetryPrefill(platform) {
    return sendRuntimeMessage({
      type: "RETRY_PREFILL",
      platform,
    });
  }

  function reportStatus(platform, state, steps, detail, extra) {
    return sendRuntimeMessage({
      type: "REPORT_STATUS",
      platform,
      state,
      steps: Array.isArray(steps) ? steps : [],
      detail: String(detail || ""),
      ...(extra || {}),
    });
  }

  window.CollieCutCommon = {
    MAX_AUTO_INJECT_BYTES,
    sleep,
    querySelectorDeep,
    waitForSelector,
    injectFileToInput,
    setFrameworkInputValue,
    isLoginRedirect,
    fetchBridgeFile,
    copyToClipboard,
    triggerDownload,
    formatTagsLine,
    buildDescriptionWithTags,
    requestPlatformJob,
    requestRetryPrefill,
    reportStatus,
  };
})();
