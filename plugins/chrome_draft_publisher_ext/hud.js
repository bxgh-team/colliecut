"use strict";

/**
 * CollieCut Publish Assistant HUD — Shadow-DOM Isolated Floating Corner Card.
 *
 * Exposes `window.CollieCutHUD.createHUD(options)`.
 * Strictly isolated from platform styles via Shadow DOM + `hud.css`.
 */

(function initCollieCutHUDModule() {
  if (window.CollieCutHUD) return;

  const HOST_ID = "colliecut-publish-hud-host";
  const MANUAL_PUBLISH_REMINDER = "核对无误后请手动点击页面「发布」按钮";

  const STATE_META = {
    queued: { label: "排队中", tone: "info" },
    opening: { label: "打开中", tone: "info" },
    login_required: { label: "需登录", tone: "warn" },
    prefilling: { label: "预填中", tone: "info" },
    ready_for_review: { label: "待核对发布", tone: "ok" },
    partial_fallback: { label: "需手动补全", tone: "warn" },
    failed: { label: "预填异常", tone: "err" },
  };

  const STEP_ICONS = {
    pending: "⏳",
    running: "⏳",
    done: "✅",
    warn: "⚠️",
    error: "❌",
  };

  function fallbackCopyText(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      return navigator.clipboard.writeText(text).catch(() => execCommandCopy(text));
    }
    return Promise.resolve(execCommandCopy(text));
  }

  function execCommandCopy(text) {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "readonly");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    ta.style.pointerEvents = "none";
    (document.body || document.documentElement).appendChild(ta);
    ta.select();
    let ok = false;
    try {
      ok = document.execCommand("copy");
    } catch (_err) {
      ok = false;
    }
    ta.remove();
    return ok;
  }

  function formatTags(tags) {
    if (!Array.isArray(tags)) return "";
    return tags
      .map((t) => String(t || "").trim())
      .filter(Boolean)
      .map((t) => (t.startsWith("#") ? t : `#${t}`))
      .join(" ");
  }

  function combineDescAndTags(description, tags) {
    const desc = String(description || "").trim();
    const tagList = Array.isArray(tags)
      ? tags.map((t) => String(t || "").trim()).filter(Boolean)
      : [];
    const missing = tagList
      .map((t) => (t.startsWith("#") ? t : `#${t}`))
      .filter((hashTag) => !desc.includes(hashTag));
    if (!missing.length) return desc;
    return desc ? `${desc}\n\n${missing.join(" ")}` : missing.join(" ");
  }

  function flashButton(btn, feedbackText) {
    const original = btn.dataset.origLabel || btn.textContent;
    btn.dataset.origLabel = original;
    btn.textContent = feedbackText;
    btn.classList.add("cc-copied");
    setTimeout(() => {
      btn.textContent = original;
      btn.classList.remove("cc-copied");
    }, 1500);
  }

  function createHUD(options) {
    const opts = options || {};
    const platformLabel = opts.platformLabel || opts.platform || "创作平台";

    let host = document.getElementById(HOST_ID);
    if (host) {
      host.remove();
    }

    host = document.createElement("div");
    host.id = HOST_ID;
    host.style.position = "fixed";
    host.style.right = "20px";
    host.style.bottom = "20px";
    host.style.zIndex = "2147483647";

    const shadow = host.attachShadow({ mode: "open" });

    if (typeof chrome !== "undefined" && chrome.runtime && typeof chrome.runtime.getURL === "function") {
      const link = document.createElement("link");
      link.rel = "stylesheet";
      link.href = chrome.runtime.getURL("hud.css");
      shadow.appendChild(link);
    }

    const card = document.createElement("section");
    card.className = "cc-hud-card";
    card.setAttribute("aria-label", "CollieCut Publish Assistant");

    // Header
    const header = document.createElement("div");
    header.className = "cc-hud-header";

    const titleWrap = document.createElement("div");
    titleWrap.className = "cc-hud-title-wrap";

    const dot = document.createElement("span");
    dot.className = "cc-hud-dot";

    const titleEl = document.createElement("div");
    titleEl.className = "cc-hud-title";
    titleEl.textContent = `CollieCut · ${platformLabel}`;

    titleWrap.appendChild(dot);
    titleWrap.appendChild(titleEl);

    const headerActions = document.createElement("div");
    headerActions.className = "cc-hud-header-actions";

    const badge = document.createElement("span");
    badge.className = "cc-hud-badge";
    badge.textContent = "准备中";

    const toggleBtn = document.createElement("button");
    toggleBtn.type = "button";
    toggleBtn.className = "cc-hud-toggle-btn";
    toggleBtn.textContent = "收起";

    headerActions.appendChild(badge);
    headerActions.appendChild(toggleBtn);
    header.appendChild(titleWrap);
    header.appendChild(headerActions);

    // Body
    const body = document.createElement("div");
    body.className = "cc-hud-body";

    const warningBox = document.createElement("div");
    warningBox.className = "cc-hud-warning cc-hud-hidden";

    const loginBox = document.createElement("div");
    loginBox.className = "cc-hud-login-box cc-hud-hidden";

    const loginText = document.createElement("div");
    loginText.className = "cc-hud-login-text";
    loginText.textContent = "检测到当前平台尚未登录，请先在页面扫码登录。";

    const resumeBtn = document.createElement("button");
    resumeBtn.type = "button";
    resumeBtn.className = "cc-hud-primary-btn";
    resumeBtn.textContent = "登录后点此继续预填";

    loginBox.appendChild(loginText);
    loginBox.appendChild(resumeBtn);

    // Progress bar
    const progressWrap = document.createElement("div");
    progressWrap.className = "cc-hud-progress-wrap cc-hud-hidden";

    const progressLabelRow = document.createElement("div");
    progressLabelRow.className = "cc-hud-progress-label";
    const progressText = document.createElement("span");
    const progressPct = document.createElement("span");
    progressLabelRow.appendChild(progressText);
    progressLabelRow.appendChild(progressPct);

    const progressTrack = document.createElement("div");
    progressTrack.className = "cc-hud-progress-track";
    const progressFill = document.createElement("div");
    progressFill.className = "cc-hud-progress-fill";
    progressTrack.appendChild(progressFill);

    progressWrap.appendChild(progressLabelRow);
    progressWrap.appendChild(progressTrack);

    // Steps list
    const stepsSection = document.createElement("div");
    const stepsTitle = document.createElement("div");
    stepsTitle.className = "cc-hud-section-title";
    stepsTitle.textContent = "自动预填步骤";
    const stepsList = document.createElement("ul");
    stepsList.className = "cc-hud-steps";
    stepsSection.appendChild(stepsTitle);
    stepsSection.appendChild(stepsList);

    // Quick copy & fallback actions
    const actionsSection = document.createElement("div");
    const actionsTitle = document.createElement("div");
    actionsTitle.className = "cc-hud-section-title";
    actionsTitle.textContent = "一键复制与兜底操作";
    const actionsGrid = document.createElement("div");
    actionsGrid.className = "cc-hud-actions";

    const copyTitleBtn = document.createElement("button");
    copyTitleBtn.type = "button";
    copyTitleBtn.className = "cc-hud-btn";
    copyTitleBtn.textContent = "复制标题";

    const copyDescTagsBtn = document.createElement("button");
    copyDescTagsBtn.type = "button";
    copyDescTagsBtn.className = "cc-hud-btn";
    copyDescTagsBtn.textContent = "复制正文+标签";

    const copyTagsBtn = document.createElement("button");
    copyTagsBtn.type = "button";
    copyTagsBtn.className = "cc-hud-btn";
    copyTagsBtn.textContent = "复制标签";

    const copyVideoPathBtn = document.createElement("button");
    copyVideoPathBtn.type = "button";
    copyVideoPathBtn.className = "cc-hud-btn";
    copyVideoPathBtn.textContent = "复制视频路径";

    const retryBtn = document.createElement("button");
    retryBtn.type = "button";
    retryBtn.className = "cc-hud-btn";
    retryBtn.textContent = "重新自动预填";

    const downloadCoverBtn = document.createElement("button");
    downloadCoverBtn.type = "button";
    downloadCoverBtn.className = "cc-hud-btn";
    downloadCoverBtn.textContent = "下载当前封面";
    downloadCoverBtn.dataset.origLabel = "下载当前封面";

    actionsGrid.appendChild(copyTitleBtn);
    actionsGrid.appendChild(copyDescTagsBtn);
    actionsGrid.appendChild(copyTagsBtn);
    actionsGrid.appendChild(copyVideoPathBtn);
    actionsGrid.appendChild(retryBtn);
    actionsGrid.appendChild(downloadCoverBtn);
    actionsSection.appendChild(actionsTitle);
    actionsSection.appendChild(actionsGrid);

    // Pre-publish checklist
    const checklistSection = document.createElement("div");
    checklistSection.className = "cc-hud-hidden";
    const checklistTitle = document.createElement("div");
    checklistTitle.className = "cc-hud-section-title";
    checklistTitle.textContent = "发布前人工检查清单";
    const checklistBox = document.createElement("div");
    checklistBox.className = "cc-hud-checklist";
    checklistSection.appendChild(checklistTitle);
    checklistSection.appendChild(checklistBox);

    body.appendChild(warningBox);
    body.appendChild(loginBox);
    body.appendChild(progressWrap);
    body.appendChild(stepsSection);
    body.appendChild(actionsSection);
    body.appendChild(checklistSection);

    // Mandatory safety footer
    const footer = document.createElement("div");
    footer.className = "cc-hud-footer";
    footer.textContent = MANUAL_PUBLISH_REMINDER;

    card.appendChild(header);
    card.appendChild(body);
    card.appendChild(footer);
    shadow.appendChild(card);

    (document.documentElement || document.body).appendChild(host);

    let currentJob = null;
    const stepOrder = [];
    const stepMap = new Map();

    toggleBtn.addEventListener("click", () => {
      const collapsed = card.classList.toggle("cc-collapsed");
      toggleBtn.textContent = collapsed ? "展开" : "收起";
    });

    resumeBtn.addEventListener("click", () => {
      if (typeof opts.onRetry === "function") {
        opts.onRetry("login_resume");
      }
    });

    retryBtn.addEventListener("click", () => {
      if (typeof opts.onRetry === "function") {
        opts.onRetry("manual_retry");
      }
    });

    downloadCoverBtn.addEventListener("click", async () => {
      if (typeof opts.onDownloadCover === "function") {
        if (downloadCoverBtn.disabled) return;
        const orig = downloadCoverBtn.dataset.origLabel || "下载当前封面";
        downloadCoverBtn.disabled = true;
        downloadCoverBtn.textContent = "下载中…";
        try {
          const ok = await opts.onDownloadCover();
          downloadCoverBtn.textContent = orig;
          flashButton(downloadCoverBtn, ok ? "已下载 ✓" : "无可用封面");
        } catch (_err) {
          downloadCoverBtn.textContent = orig;
          flashButton(downloadCoverBtn, "下载失败");
        } finally {
          downloadCoverBtn.disabled = false;
        }
      }
    });

    copyTitleBtn.addEventListener("click", () => {
      const title = (currentJob && currentJob.platformSpec && currentJob.platformSpec.title) || "";
      fallbackCopyText(title).then(() => flashButton(copyTitleBtn, "已复制 ✓"));
    });

    copyDescTagsBtn.addEventListener("click", () => {
      const spec = (currentJob && currentJob.platformSpec) || {};
      const combined = combineDescAndTags(spec.description, spec.tags);
      fallbackCopyText(combined).then(() => flashButton(copyDescTagsBtn, "已复制 ✓"));
    });

    copyTagsBtn.addEventListener("click", () => {
      const spec = (currentJob && currentJob.platformSpec) || {};
      const tagsLine = formatTags(spec.tags);
      fallbackCopyText(tagsLine).then(() => flashButton(copyTagsBtn, "已复制 ✓"));
    });

    copyVideoPathBtn.addEventListener("click", () => {
      const videoPath = (currentJob && currentJob.videoInfo && currentJob.videoInfo.path) || "";
      fallbackCopyText(videoPath).then(() => flashButton(copyVideoPathBtn, "已复制 ✓"));
    });

    function applyTone(tone) {
      dot.className = "cc-hud-dot" + (tone === "ok" ? " cc-ok" : tone === "warn" ? " cc-warn" : tone === "err" ? " cc-err" : "");
      badge.className = "cc-hud-badge" + (tone === "ok" ? " cc-ok" : tone === "warn" ? " cc-warn" : tone === "err" ? " cc-err" : "");
    }

    function renderSteps() {
      stepsList.textContent = "";
      for (const id of stepOrder) {
        const st = stepMap.get(id);
        if (!st) continue;
        const li = document.createElement("li");
        li.className =
          "cc-hud-step" +
          (st.status === "warn" ? " cc-step-warn" : st.status === "error" ? " cc-step-err" : "");

        const iconEl = document.createElement("span");
        iconEl.className = "cc-hud-step-icon";
        iconEl.textContent = STEP_ICONS[st.status] || "⏳";

        const content = document.createElement("div");
        content.className = "cc-hud-step-content";

        const labelEl = document.createElement("div");
        labelEl.className = "cc-hud-step-label";
        labelEl.textContent = st.label;
        content.appendChild(labelEl);

        if (st.detail) {
          const detailEl = document.createElement("div");
          detailEl.className = "cc-hud-step-detail";
          detailEl.textContent = st.detail;
          content.appendChild(detailEl);
        }

        li.appendChild(iconEl);
        li.appendChild(content);
        stepsList.appendChild(li);
      }
    }

    function renderChecklist(job) {
      const spec = (job && job.platformSpec) || {};
      const items = [];
      const seen = new Set();

      const addItem = (text) => {
        const cleaned = String(text || "").trim();
        if (!cleaned || seen.has(cleaned)) return;
        seen.add(cleaned);
        items.push(cleaned);
      };

      if (Array.isArray(spec.checklist)) {
        spec.checklist.forEach(addItem);
      }
      if (spec.declared_ai && !items.some((s) => s.includes("AI"))) {
        addItem("勾选「AI 辅助生成声明」");
      }
      if (spec.original && !items.some((s) => s.includes("原创"))) {
        addItem("核对并勾选「原创声明」");
      }

      checklistBox.textContent = "";
      if (items.length === 0) {
        checklistSection.classList.add("cc-hud-hidden");
        return;
      }

      checklistSection.classList.remove("cc-hud-hidden");
      items.forEach((text) => {
        const label = document.createElement("label");
        label.className = "cc-hud-check-item";
        const cb = document.createElement("input");
        cb.type = "checkbox";
        const span = document.createElement("span");
        span.textContent = text;
        label.appendChild(cb);
        label.appendChild(span);
        checklistBox.appendChild(label);
      });
    }

    return {
      setJobData(job) {
        currentJob = job || null;
        renderChecklist(currentJob);
        const warnings = [];
        const sizeBytes = Number(
          (job && job.files && job.files.video_size_bytes) ||
            (job && job.videoInfo && job.videoInfo.size_bytes) ||
            0
        );
        const maxBytes = Number((job && job.maxAutoInjectBytes) || 500 * 1024 * 1024);
        if (sizeBytes > maxBytes) {
          const mb = (sizeBytes / (1024 * 1024)).toFixed(0);
          warnings.push(
            `成片体积 ${mb} MB 超过 500MB 安全阈值：已跳过浏览器内存注入，请点击「复制视频路径」手动选择上传。`
          );
        }
        const compWarnings =
          job && job.compliance && Array.isArray(job.compliance.warnings)
            ? job.compliance.warnings
            : [];
        compWarnings.forEach((w) => {
          const t = String(w || "").trim();
          if (t) warnings.push(t);
        });
        if (warnings.length > 0) {
          this.setWarning(warnings.join("\n"));
        } else {
          this.setWarning("");
        }
      },

      setStatus(state, detail) {
        const meta = STATE_META[state] || { label: String(state || "进行中"), tone: "info" };
        badge.textContent = meta.label;
        applyTone(meta.tone);
        if (detail) {
          footer.textContent = MANUAL_PUBLISH_REMINDER;
        }
      },

      setWarning(text) {
        const msg = String(text || "").trim();
        if (!msg) {
          warningBox.classList.add("cc-hud-hidden");
          warningBox.textContent = "";
          return;
        }
        warningBox.textContent = msg;
        warningBox.classList.remove("cc-hud-hidden");
      },

      showLoginPrompt(visible, message) {
        if (visible) {
          if (message) loginText.textContent = String(message);
          loginBox.classList.remove("cc-hud-hidden");
        } else {
          loginBox.classList.add("cc-hud-hidden");
        }
      },

      setProgress(label, percent) {
        if (!label) {
          progressWrap.classList.add("cc-hud-hidden");
          return;
        }
        const clamped = Math.max(0, Math.min(100, Math.round(Number(percent) || 0)));
        progressText.textContent = String(label);
        progressPct.textContent = `${clamped}%`;
        progressFill.style.width = `${clamped}%`;
        progressWrap.classList.remove("cc-hud-hidden");
      },

      setStep(id, label, status, detail) {
        if (!stepMap.has(id)) {
          stepOrder.push(id);
        }
        stepMap.set(id, {
          id,
          label: String(label || id),
          status: status || "pending",
          detail: detail ? String(detail) : "",
        });
        renderSteps();
      },

      getStepsSummary() {
        return stepOrder
          .map((id) => stepMap.get(id))
          .filter(Boolean)
          .map((st) => `${STEP_ICONS[st.status] || "⏳"} ${st.label}${st.detail ? `: ${st.detail}` : ""}`);
      },

      destroy() {
        if (host && host.parentNode) {
          host.parentNode.removeChild(host);
        }
      },
    };
  }

  window.CollieCutHUD = {
    createHUD,
    MANUAL_PUBLISH_REMINDER,
  };
})();
