"use strict";

/**
 * CollieCut Creator Studio Adapter — Xiaohongshu (`creator.xiaohongshu.com`).
 *
 * Resiliently prefills video, title, description + #tags, and cover (when visible)
 * into Xiaohongshu Creator Studio video note drafts, updating the Shadow-DOM HUD
 * and local bridge.
 *
 * HARD SAFETY INVARIANT: Strictly NEVER queries or clicks any final publish button.
 */

(function initXiaohongshuAdapter() {
  if (window.__colliecutXhsAdapterInit) return;
  window.__colliecutXhsAdapterInit = true;

  const PLATFORM = "xiaohongshu";
  const PLATFORM_LABEL = "小红书 Xiaohongshu";
  const Common = window.CollieCutCommon;
  const HUDModule = window.CollieCutHUD;
  if (!Common || !HUDModule) return;

  const LOGIN_PATTERNS = [
    "/login",
    "/passport",
    "signin",
    "/auth",
    "qrcode",
  ];

  const LOGIN_DOM_HINTS = [
    '[class*="login-box"]',
    '[class*="qrcode-img"]',
    '[class*="login-container"]',
  ];

  const VIDEO_INPUT_SELECTORS = [
    'input.upload-input[type="file"]:not([accept*="image"])',
    'input[type="file"][accept*="video"]',
    'input[type="file"][accept*=".mp4"]',
    '[class*="upload"] input[type="file"]:not([accept*="image"])',
    'input[type="file"]:not([accept*="image"])',
  ];

  const TITLE_SELECTORS = [
    'input[placeholder*="填写标题会有更多赞"]',
    'input[placeholder*="填写标题"]',
    'input[placeholder*="标题"]',
    '.d-input input[type="text"]',
    'input[maxlength="20"]',
  ];

  const DESCRIPTION_SELECTORS = [
    '#post-textarea[contenteditable="true"]',
    '.ql-editor[contenteditable="true"]',
    '.tiptap.ProseMirror[contenteditable="true"]',
    '[data-placeholder*="填写更全面的描述信息"]',
    '[data-placeholder*="输入正文描述"]',
    '[contenteditable="true"][class*="editor"]',
    '[contenteditable="true"][role="textbox"]',
    'textarea[placeholder*="正文"]',
    'textarea[placeholder*="描述"]',
  ];

  const COVER_INPUT_SELECTORS = [
    'input[type="file"][accept*="image"]',
    '[class*="cover"] input[type="file"]',
  ];

  let hud = null;
  let activeJob = null;
  let isRunning = false;
  let lastSessionRunKey = null;

  function ensureHUD(job) {
    if (!hud) {
      hud = HUDModule.createHUD({
        platform: PLATFORM,
        platformLabel: PLATFORM_LABEL,
        onRetry: async () => {
          const res = await Common.requestRetryPrefill(PLATFORM);
          const freshJob = (res && res.ok && res.job) || activeJob;
          if (freshJob) {
            runPrefill(freshJob, { force: true });
          }
        },
        onDownloadCover: async () => {
          if (!activeJob) return false;
          const ratio = (activeJob.platformSpec && activeJob.platformSpec.cover_ratio) || "3:4";
          const file = await Common.fetchBridgeFile({
            kind: "cover",
            ratio,
            sessionId: activeJob.sessionId,
          });
          Common.triggerDownload(file.blob, file.filename);
          return true;
        },
      });
    }
    if (job) {
      hud.setJobData(job);
    }
    return hud;
  }

  async function syncStatus(state, detail, extra) {
    if (hud) {
      hud.setStatus(state, detail);
    }
    const steps = hud ? hud.getStepsSummary() : [];
    await Common.reportStatus(PLATFORM, state, steps, detail, extra);
  }

  async function runPrefill(job, options) {
    const opts = options || {};
    if (!job || !job.platformSpec) return;
    const runKey = `${job.sessionId}:${window.location.href}`;
    if (isRunning) {
      return;
    }
    if (!opts.force && lastSessionRunKey === runKey) {
      return;
    }

    isRunning = true;
    activeJob = job;
    lastSessionRunKey = runKey;

    const panel = ensureHUD(job);
    panel.showLoginPrompt(false);
    panel.setProgress("", 0);

    const spec = job.platformSpec || {};
    const files = job.files || {};
    let hasFallbackWarning = false;
    let videoAckSent = false;

    const ackVideoSlot = async (state, detail) => {
      if (videoAckSent) return;
      videoAckSent = true;
      await syncStatus(state, detail, { videoInjected: true });
    };

    try {
      panel.setStep("auth", "检查小红书创作者登录状态", "running", "");
      panel.setStep("video", "注入成片视频", "pending", "");
      panel.setStep("title", "填充笔记标题", "pending", "");
      panel.setStep("description", "填充正文与话题标签", "pending", "");
      panel.setStep("cover", "尝试注入封面图", "pending", "");
      await syncStatus("prefilling", "正在检测页面并准备预填视频笔记");

      // Step 1: Login detection
      const initialVideoInput = await Common.waitForSelector(VIDEO_INPUT_SELECTORS, 4500);
      const initialTitleInput = initialVideoInput
        ? null
        : await Common.waitForSelector(TITLE_SELECTORS, 1000, { visibleOnly: true });

      if (
        !initialVideoInput &&
        !initialTitleInput &&
        Common.isLoginRedirect(window.location.href, LOGIN_PATTERNS, LOGIN_DOM_HINTS)
      ) {
        panel.setStep("auth", "检查小红书创作者登录状态", "warn", "当前页面需要扫码登录");
        panel.showLoginPrompt(
          true,
          "检测到小红书创作服务平台未登录，请先在页面扫码登录，进入视频上传页后点击下方按钮继续预填。"
        );
        await ackVideoSlot("login_required", "等待用户扫码登录小红书创作者平台");
        return;
      }

      panel.setStep("auth", "检查小红书创作者登录状态", "done", "已进入创作服务平台");

      // Step 2: Video file injection (with >500MB RAM safety guard)
      const videoSize = Number(files.video_size_bytes || (job.videoInfo && job.videoInfo.size_bytes) || 0);
      const maxBytes = Number(job.maxAutoInjectBytes || Common.MAX_AUTO_INJECT_BYTES);

      if (videoSize > maxBytes) {
        hasFallbackWarning = true;
        const sizeMb = (videoSize / (1024 * 1024)).toFixed(0);
        panel.setStep(
          "video",
          "注入成片视频",
          "warn",
          `视频 ${sizeMb}MB 超过 500MB 安全上限，已跳过自动注入，请点「复制视频路径」手动上传`
        );
        await ackVideoSlot("prefilling", "成片超过 500MB，已切换手动上传提示");
      } else {
        const videoInput = initialVideoInput || (await Common.waitForSelector(VIDEO_INPUT_SELECTORS, 8000));
        if (!videoInput) {
          hasFallbackWarning = true;
          panel.setStep(
            "video",
            "注入成片视频",
            "warn",
            "未找到视频上传控件（如已手动上传可忽略，或点「复制视频路径」手动选择）"
          );
          await ackVideoSlot("prefilling", "未定位到视频上传输入框，转入笔记表单填充");
        } else {
          panel.setStep("video", "注入成片视频", "running", "正在从本地桥接分片读取视频…");
          try {
            const videoFile = await Common.fetchBridgeFile({
              kind: "video",
              sessionId: job.sessionId,
              onProgress: ({ percent }) => {
                panel.setProgress("读取本地视频中", percent);
              },
            });
            panel.setProgress("", 0);
            const injectRes = Common.injectFileToInput(
              videoInput,
              videoFile.blob,
              videoFile.filename,
              videoFile.mimeType
            );
            if (injectRes.ok) {
              panel.setStep("video", "注入成片视频", "done", `已注入 ${videoFile.filename}`);
            } else {
              hasFallbackWarning = true;
              panel.setStep("video", "注入成片视频", "warn", `注入受限：${injectRes.error}`);
            }
          } catch (err) {
            panel.setProgress("", 0);
            hasFallbackWarning = true;
            const errMsg = err instanceof Error ? err.message : String(err);
            panel.setStep(
              "video",
              "注入成片视频",
              "warn",
              `${errMsg}（请点「复制视频路径」手动上传）`
            );
          }
          await ackVideoSlot("prefilling", "视频注入阶段已交接，正在填充笔记信息");
        }
      }

      // Step 3: Wait for Xiaohongshu editor form to render
      await Common.sleep(900);
      const titleEl = await Common.waitForSelector(TITLE_SELECTORS, 18000, { visibleOnly: true });

      // Step 4: Fill title
      if (spec.title) {
        if (titleEl) {
          const titleRes = Common.setFrameworkInputValue(titleEl, spec.title);
          if (titleRes.ok) {
            panel.setStep("title", "填充笔记标题", "done", spec.title);
          } else {
            hasFallbackWarning = true;
            panel.setStep("title", "填充笔记标题", "warn", "自动写入受限，请点「复制标题」粘贴");
          }
        } else {
          hasFallbackWarning = true;
          panel.setStep("title", "填充笔记标题", "warn", "未定位到标题栏，请点「复制标题」粘贴");
        }
      } else {
        panel.setStep("title", "填充笔记标题", "done", "清单未配置标题，已跳过");
      }

      // Step 5: Fill description + #tags
      const descWithTags = Common.buildDescriptionWithTags(spec.description, spec.tags);
      if (descWithTags) {
        const descEl = await Common.waitForSelector(DESCRIPTION_SELECTORS, 8000, { visibleOnly: true });
        if (descEl) {
          const descRes = Common.setFrameworkInputValue(descEl, descWithTags);
          if (descRes.ok) {
            panel.setStep("description", "填充正文与话题标签", "done", "已写入正文及话题标签");
          } else {
            hasFallbackWarning = true;
            panel.setStep(
              "description",
              "填充正文与话题标签",
              "warn",
              "富文本写入受限，请点「复制正文+标签」粘贴"
            );
          }
        } else {
          hasFallbackWarning = true;
          panel.setStep(
            "description",
            "填充正文与话题标签",
            "warn",
            "未定位到正文编辑器，请点「复制正文+标签」粘贴"
          );
        }
      } else {
        panel.setStep("description", "填充正文与话题标签", "done", "无正文内容，已跳过");
      }

      // Step 6: Opportunistic cover injection (3:4 default for Xiaohongshu)
      const coverRatio = spec.cover_ratio || "3:4";
      const hasCover = files.covers && Object.keys(files.covers).length > 0;
      if (hasCover) {
        const coverInput = await Common.waitForSelector(COVER_INPUT_SELECTORS, 3500);
        if (coverInput) {
          try {
            const coverFile = await Common.fetchBridgeFile({
              kind: "cover",
              ratio: coverRatio,
              sessionId: job.sessionId,
            });
            const coverRes = Common.injectFileToInput(
              coverInput,
              coverFile.blob,
              coverFile.filename,
              coverFile.mimeType
            );
            if (coverRes.ok) {
              panel.setStep("cover", "尝试注入封面图", "done", `已注入 ${coverRatio} 封面`);
            } else {
              hasFallbackWarning = true;
              panel.setStep(
                "cover",
                "尝试注入封面图",
                "warn",
                "封面控件未接受自动注入，可点「下载当前封面」手动上传"
              );
            }
          } catch (_err) {
            hasFallbackWarning = true;
            panel.setStep(
              "cover",
              "尝试注入封面图",
              "warn",
              "封面读取失败，可点「下载当前封面」手动上传"
            );
          }
        } else {
          hasFallbackWarning = true;
          panel.setStep(
            "cover",
            "尝试注入封面图",
            "warn",
            "封面入口需在视频解析后打开，可点「下载当前封面」手动设置"
          );
        }
      } else {
        panel.setStep("cover", "尝试注入封面图", "done", "清单未附带封面文件");
      }

      // Final state — strictly stop in pre-publish review state!
      const finalState = hasFallbackWarning ? "partial_fallback" : "ready_for_review";
      const finalDetail = hasFallbackWarning
        ? "部分字段需手动补全，核对无误后请手动点击页面「发布」按钮"
        : "草稿已预填完成，核对无误后请手动点击页面「发布」按钮";
      await syncStatus(finalState, finalDetail, { videoInjected: true });
    } catch (err) {
      const detail = `预填过程发生异常：${err instanceof Error ? err.message : String(err)}`;
      panel.setStep("error", "预填中断", "error", detail);
      await syncStatus("failed", detail, { videoInjected: true });
    } finally {
      isRunning = false;
    }
  }

  chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (!message || typeof message !== "object") return false;
    if (message.type === "PLATFORM_JOB" && message.job && message.job.platform === PLATFORM) {
      runPrefill(message.job, { force: false });
      sendResponse({ ok: true });
      return false;
    }
    if (message.type === "RETRY_PREFILL") {
      const job = (message.job && message.job.platform === PLATFORM ? message.job : activeJob) || null;
      if (job) {
        runPrefill(job, { force: true });
        sendResponse({ ok: true });
      } else {
        sendResponse({ ok: false, error: "no_job" });
      }
      return false;
    }
    return false;
  });

  // Proactively request active session job on mount (handles post-login redirects cleanly)
  Common.requestPlatformJob(PLATFORM).then((res) => {
    if (res && res.ok && res.job) {
      runPrefill(res.job, { force: false });
    }
  });
})();
