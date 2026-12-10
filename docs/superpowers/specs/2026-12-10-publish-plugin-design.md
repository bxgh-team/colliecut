# CollieCut 多平台发布插件系统设计文档（Publish Plugin & Chrome Draft Publisher）

- **日期**：2026-12-10
- **状态**：待用户终审（Ready for Approval — 已完成独立盲审并收敛全部工程边界）
- **适用范围**：CollieCut（`crates/speech-engine`, `crates/app-egui`, `crates/mcp-server`, `schemas/`, `plugins/`, `skills/`, `scripts/`）

---

## 1. 背景与目标（Intent & Why）

CollieCut v0.6.4 已打通从素材、声明式 `storyboard.json` 编译、GPU 渲染、自动封面到 60fps 审片的完整视频制作链路（例如「低速滑行」系列 `9:16` 竖屏 MV，项目目录天然产出成片 `MP4`、`.srt` 字幕、`.cover.jpg` 封面与 `storyboard.json`）。

对于刚起步的个人视频创作者，真正耗费精力的瓶颈已转移到**导出之后的多平台分发**，且痛点同时存在于两端：
1. **内容适配繁琐**：不同平台要求不同比例封面（`9:16`、`3:4`、`16:9`）、差异化语境的标题/简介/标签，且各有审核红线（例如国内平台对「卷一 / 第一幕」等短剧词汇的拦截、AI 辅助生成声明提醒）。
2. **机械上传重复**：逐个打开多个创作者后台上传视频、换封面、复制粘贴标题与标签，重复劳动极高。

本设计的目标是：**在不污染 CollieCut 剪辑核心、不引入新手号风控隐患的前提下，以标准插件形态（`PluginCategory::Publish`）打通“发布包自动生成 → 真实 Chrome 浏览器半自动预填 → 人工 30 秒核对发布”的闭环。**

---

## 2. 目标、非目标与反目标（Goals / Non-Goals / Anti-Goals）

### Goals（必须达成）
- **标准发布插件架构**：在 CollieCut 中新增 `PluginCategory::Publish`，沿用现有声明式 `plugins/*.json` + `PluginTransport::Cli` 体系，CLI / MCP / GUI 三端统一可用。
- **发布包（Publish Kit）标准化**：定义 `schemas/publish.schema.json`，基于现有工程一次生成多比例封面（`9:16`、`3:4`、`16:9`）、分平台差异化文案结构与审核红线预检结果。
- **真实浏览器半自动草稿预填**：通过官方插件 `chrome_draft_publisher`（本地临时桥接服务 + 极简 MV3 Chrome 扩展），复用用户日常已登录的 Chrome 账号态，自动打开目标后台、注入视频与对应比例封面、填充对应平台文案，并停在发布前等待人工确认。
- **DOM 改版不瘫痪（优雅降级）**：每个平台后台页面注入轻量浮窗兜底卡片（HUD）；即便平台改版导致某个字段自动填入失败，浮窗仍提供一键复制标题/正文/标签与手动重注入口，绝不阻断发布流程。
- **首批覆盖 4 大国内核心平台**：抖音（`creator.douyin.com`）、小红书（`creator.xiaohongshu.com`）、微信视频号（`channels.weixin.qq.com`）、B站（`member.bilibili.com`），按两期稳步落地。

### Non-Goals（明确不做）
- **不做无人值守全自动点击“发布”**：Chrome 扩展绝不自动点击各平台最终的“发布 / 立即发表”按钮，最后一击始终由创作者本人确认（便于顺手勾选原创/AI 声明/合集/热门活动/定时排期）。
- **不做云端账号托管或多账号矩阵群控**：所有视频文件、封面、文案与登录态严格留在用户本机。
- **不将平台 DOM 逻辑编入 CollieCut Rust 核心**：平台适配脚本完全位于外部插件目录中，平台改版时无需重编 CollieCut。
- **本期不做多平台数据回收/评论管理**（未来可通过独立插件扩展）。

### Anti-Goals（即使技术上可行也要坚决避免的失败模式）
- **触发新手号限流或风控**：禁止使用无头 Playwright/Puppeteer 作为默认发布通道，禁止并发瞬间向所有平台疯狂发请求。
- **破坏 CollieCut MIT + LGPL 边界或引入重型前端构建链**：Chrome 扩展采用纯原生 MV3 JavaScript/HTML/CSS（零 npm 打包依赖），本地桥接采用 Python 标准库（零第三方包依赖）。
- **本地端口暴露文件安全风险**：本地桥接服务仅监听 `127.0.0.1`、使用每次运行随机生成的 256-bit `session_token`、严格限定只能访问当前 `publish.json` 白名单内的视频与封面文件、任务完成或超时自动退出。

---

## 3. 架构约束（Constraints）

1. **复用 CollieCut 现有插件基础设施**：沿用 `crates/speech-engine/src/plugins.rs` 中的 `ColliePluginManifest`、`PluginCategory`、`PluginTransport::Cli`、`default_plugins_dir()` 与模板变量渲染机制。
2. **与现有导出与目录规范兼容**：默认输出在当前作品目录的 `publish/` 子目录下（例如 `~/Movies/CollieCut/<歌曲名>/publish/`），不覆盖原有 `<歌曲名>_MV.mp4` 和 `<歌曲名>.cover.jpg`。
3. **跨平台可执行（macOS / Windows / Linux）**：本地桥接脚本使用标准 Python 3（与 CollieCut 现有插件生态一致）；拉起浏览器优先定向打开 **Google Chrome**（macOS 走 `open -a "Google Chrome"`，Windows/Linux 查找 Chrome 可执行文件，仅未安装 Chrome 时回退系统默认浏览器），并支持通过可选配置/环境变量指定 Chrome Profile（默认使用当前/Default Profile）。
4. **低速滑行及通用项目均适用**：多比例封面派生必须既支持「低速滑行」这类自带 `V2` 顶部标题遮罩的竖屏工程，也支持普通横屏/竖屏工程，不能盲目中心裁切把标题或印章裁断。

---

## 4. 方案权衡（Approaches Considered）

在确定当前方案前，评估了三条可行路径（直接淘汰了“在 Rust 内逆向平台私有接口”这一高危维护黑洞）：

| 方案 | 做法 | 核心优势 | 主要代价/风险 | 结论 |
| --- | --- | --- | --- | --- |
| **方案 A（已选定）**：CollieCut `Publish` 插件 + 自研极简 MV3 Chrome 扩展 + 浮窗兜底 | CollieCut 生成标准 `publish/` 发布包；插件起本地临时桥接，触发用户真实 Chrome 里的专属扩展逐页填表停在发布前 | 真实浏览器指纹+人工最终点发布，**新手号最安全**；原生支持**分平台差异文案 + 3 种不同比例封面**；浮窗兜底保证改版不瘫痪；与 Rust 核心解耦 | 视频号等登录态过期需手动扫码；最后需人工点几下“发布” | **选定** |
| **方案 A1（备选否决）**：桥接开源 `MultiPost` 扩展 | 同样走真实 Chrome，但把发布包喂给 MultiPost Extension API | 省去写平台 DOM 注入脚本 | MultiPost 偏向同一套标题/封面群发，对差异化封面/文案支持不顺手，且完整商店版含闭源 Agent 模块 | 否决（但开放协议不排斥社区适配） |
| **方案 B**：外挂开源 `social-auto-upload`（Playwright RPA） | 写薄适配器调用 `sau` CLI 自动上传并定时发布 | 自动化最彻底、支持无人值守排期 | Playwright 特征易触发滑块/风控，平台新增必填项易卡死，对冷启动新手号风险过高 | 否决作为默认（未来可作为可选 `Publish` 插件接入） |
| **方案 C**：CollieCut 只出发布包，上传交给商业分发软件（蚁小二/媒小帮） | 商业客户端承担多平台上传与保活 | 维护成本接近 0 | 需向第三方托管登录态；多平台差异封面+差异文案灌入不灵活 | 否决 |

---

## 5. 详细设计

### 5.1 总体数据流

```text
[1. 剪辑与渲染完成]
  ~/Movies/CollieCut/<作品>/
    ├── storyboard.json / <作品>.ccut.json
    ├── lyrics.srt
    ├── <作品>_MV.mp4
    └── <作品>.cover.jpg (原工程比例)
          │
          ▼  (CLI: colliecut publish-kit / MCP: prepare_publish_kit / GUI: 导出后一键准备)
[2. CollieCut Core: 发布包生成 + 审核预检]
  ~/Movies/CollieCut/<作品>/publish/
    ├── publish.json            # 符合 schemas/publish.schema.json 的标准化多平台清单
    ├── publish_summary.md      # 人类可读审阅稿（含各平台文案与审核自检报告）
    └── covers/
          ├── cover_9x16.jpg    # 1080×1920（抖音 / 视频号竖版封面）
          ├── cover_3x4.jpg     # 1080×1440（小红书 / 抖音推荐流封面）
          └── cover_16x9.jpg    # 1920×1080（B站 / 横屏封面）
          │
          ▼  (AI Agent 可在此时读取 storyboard/lyrics 精修 publish.json 各平台差异文案)
          ▼  (CLI: colliecut publish / MCP: publish_video / GUI: 一键发送到浏览器)
[3. CollieCut Core: PluginCategory::Publish 调度]
  run_publish_plugin(plugin_id, publish_json, platforms_filter)
          │
          ▼  spawn CLI plugin (plugins/chrome_draft_publisher.json)
[4. Plugin Runner: chrome_publish_bridge.py]
  启动 127.0.0.1:<随机端口> + 一次性 token
  → 拉起默认 Chrome 访问 http://127.0.0.1:<port>/launch?token=<token>
          │
          ▼
[5. Chrome Extension (MV3): CollieCut Publisher]
  接管会话 → 按 1.5s 间隔打开已选平台创作者后台标签页
  → 注入 MP4 + 对应比例封面 + 对应平台标题/正文/标签
  → 渲染右上角「CollieCut 发布助手 HUD」
  → 停在“发布前 / 草稿”状态（绝不自动点最终发布）
  → 回传各平台预填状态到 127.0.0.1/status
          │
          ▼
[6. 创作者 30 秒人工终审]
  扫一眼 4 个标签页（勾选原创 / AI 生成声明 / 合集 / 定时）→ 点发布 → 桥接服务自动退出
```

---

### 5.2 标准发布清单协议（`schemas/publish.schema.json`）

`publish.json` 是 CollieCut Core 与一切 `Publish` 插件（Chrome 扩展、未来 `social-auto-upload` 或 YouTube API 插件）之间的**唯一契约**。核心结构如下：

```json
{
  "schema_version": "1.0",
  "title": "生日快乐",
  "project_dir": "/Users/weiwu/Movies/CollieCut/生日快乐",
  "video": {
    "path": "/Users/weiwu/Movies/CollieCut/生日快乐/生日快乐_MV.mp4",
    "width": 1080,
    "height": 1920,
    "duration_sec": 182.4,
    "size_bytes": 48234496
  },
  "covers": {
    "9:16": "/Users/weiwu/Movies/CollieCut/生日快乐/publish/covers/cover_9x16.jpg",
    "3:4": "/Users/weiwu/Movies/CollieCut/生日快乐/publish/covers/cover_3x4.jpg",
    "16:9": "/Users/weiwu/Movies/CollieCut/生日快乐/publish/covers/cover_16x9.jpg"
  },
  "compliance": {
    "passed": true,
    "errors": [],
    "warnings": [
      "检测到可能含 AI 辅助创作素材，建议发布前勾选各平台「AI 生成/辅助声明」"
    ]
  },
  "platforms": {
    "douyin": {
      "enabled": true,
      "title": "有爱的日子，每天都值得说一声生日快乐",
      "description": "低速滑行 · 原创 R&B 生日歌《生日快乐》...",
      "tags": ["低速滑行", "原创音乐", "生日快乐", "治愈系MV"],
      "cover_ratio": "9:16",
      "secondary_cover_ratio": "3:4",
      "declared_ai": true,
      "original": true,
      "checklist": ["确认音乐/原创声明", "确认勾选 AI 辅助生成声明", "可选加入「低速滑行」合集"]
    },
    "xiaohongshu": {
      "enabled": true,
      "title": "把这首温柔的生日歌，送给所有被爱包围的日子🎂",
      "description": "《生日快乐》- 低速滑行\n...",
      "tags": ["低速滑行", "生日快乐", "治愈系音乐", "原创歌曲", "绘本风MV"],
      "cover_ratio": "3:4",
      "declared_ai": true,
      "original": true,
      "checklist": ["检查 3:4 封面首图裁切", "确认勾选 AI 生成声明"]
    },
    "weixin_channels": {
      "enabled": true,
      "title": "低速滑行｜生日快乐",
      "description": "有爱的日子天天快乐。所有的快乐，我们都值得。",
      "tags": ["低速滑行", "原创音乐", "生日快乐"],
      "cover_ratio": "9:16",
      "declared_ai": true,
      "original": true,
      "checklist": ["视频号登录态易过期，如跳转登录页请扫码后点 HUD 重试", "确认原创声明与合集"]
    },
    "bilibili": {
      "enabled": true,
      "title": "【低速滑行】《生日快乐》有爱的日子天天快乐｜绘本风原创R&B MV",
      "description": "作词/作曲/视觉：低速滑行\n...",
      "tags": ["原创音乐", "MV", "低速滑行", "R&B", "治愈"],
      "cover_ratio": "16:9",
      "category": "音乐·原创音乐",
      "original": true,
      "declared_ai": true,
      "checklist": ["确认分区（音乐-原创音乐）与自制标签", "确认 16:9 封面清晰无裁切"]
    }
  }
}
```

**平台字段硬约束（由预检器自动校验）**：
- `douyin`：标题 ≤ 30 字，简介+话题总长 ≤ 1000 字，建议标签 3–5 个；
- `xiaohongshu`：标题 ≤ 20 字，正文 ≤ 1000 字，建议标签 5–10 个，封面优先 `3:4`；
- `weixin_channels`：短标题 ≤ 16 字，描述 ≤ 1000 字；
- `bilibili`：标题 ≤ 80 字，标签 ≤ 10 个（每个 ≤ 20 字），封面强制 `16:9`（`1920×1080` 或 `1280×720`）。

---

### 5.3 多比例封面派生策略（CollieCut Core）

CollieCut 已有 GPU 帧采样与封面渲染能力（`render_storyboard_cover`）及纯 Rust `resvg` 引擎。在 `publish-kit` 生成多比例封面时，**不能简单居中硬裁切**（否则会把 9:16 竖屏顶部的标题与印章直接切掉），采用分情况安全构图：

1. **`9:16` (`1080×1920`)**：
   - 源工程本身是 `9:16` 时，直接复用已有 `<output>.cover.jpg`（或按 hero frame 重新渲染）；
   - 源工程是横屏 `16:9` 时，采用与 CollieCut `contain_blurred_bg` 同源策略：背景径向毛玻璃虚化铺满 + 中央无裁切嵌入 `16:9` 主画面 + 上方安全区渲染标题。
2. **`3:4` (`1080×1440`，小红书/抖音信息流黄金比例)**：
   - 源工程是 `9:16`（如「低速滑行」顶部标题 `y=0..656` + 中央 `16:9` 画面 `y=656..1264` + 底部留白 `y=1264..1920`）时，**智能偏上构图（Smart Top-Anchor Crop）**：以主画面与顶部标题区联合包围盒为核心取 `1080×1440`（`y ≈ 80..1520`，优先保留顶部标题、红印章与完整中央 `16:9` 画框，只裁掉底部纯留白区），彻底避免切字！
   - 若为非画框类全屏竖屏，支持在 `publish.json` 中指定 `cover_crop_anchor: "top" | "center" | "smart"`（默认 `"smart"`）。
3. **`16:9` (`1920×1080`，B站/YouTube)**：
   - 若工程中存在中央 `16:9` 实拍/插画主画面（例如「低速滑行」风格 `V1` 本身就是 `16:9` 素材），**直接对无遮罩的 `V1` hero frame 按 `1920×1080` 渲染高清横屏画面**，并在左上/左下角叠加干净标题（或 SVG 印章角标），彻底告别竖屏转横屏的黑边/大白边！
   - 若源素材本身是全屏 `9:16` 竖屏，则采用 `contain_blurred_bg` 毛玻璃横版背景 + 中央主体 + 侧边标题排版。

*(注：具体 `smart` 裁切窗口计算与背景色检测细节留给实现者按实测样本微调，并在 `publish-kit` 输出 JSON 中返回三张封面的路径，方便人工/Agent 快速视觉检查。)*

---

### 5.4 发前合规与规格预检（Pre-Publish Linter）

在 `publish-kit` 与 `publish` 执行前自动运行纯本地规则校验，输出 `errors`（阻断项，可 `--force` 跳过）和 `warnings`（提醒项）：
- **文件与规格检查**：MP4 是否存在且可读、各启用平台对应比例封面是否存在、视频时长与文件体积是否超出目标平台上限（如小红书/抖音/B站常见阈值）。
- **审核红线词扫描**：扫描 `publish.json` 所有平台的 `title` / `description` / `tags` 以及项目内 `.srt` 字幕文本：
  - 内置高危短剧审核触发词规则（如 `卷一`、`卷二`、`第一幕`、`第二幕`、`Act 1`、`Chapter 1` 等），命中即报 **Error**；
  - 支持用户扩展自定义敏感词表（`~/.config/colliecut/publish_blocklist.txt` 或同等应用配置目录）。
- **平台长度与声明校验**：标题/标签超长自动标错；若开启 `declared_ai: true` 或项目由 AI 素材构成，在对应平台的 `checklist` 中自动注入「记得勾选 AI 辅助生成声明」提示。

---

### 5.5 CollieCut Core 扩展点（最小侵入改动）

1. **`crates/speech-engine/src/plugins.rs`**：
   - 在 `PluginCategory` 枚举新增 `Publish`（serde 序列化为 `"publish"`）。
   - 修复/增强插件模板变量解析：`{{plugin_dir}}` 优先解析为 `manifest.source_path.parent()`，缺失时再回退 `default_plugins_dir()`，保证内置与用户目录插件路径一致。
   - 新增多文件插件包部署辅助（支持同步 `.json` + `scripts/` + 扩展子目录到 `default_plugins_dir()`，不再只复制单个 `.json`）。
   - 新增 `run_publish_plugin(plugin_id: Option<&str>, publish_json: &Path, platforms: &[String]) -> Result<PublishPluginReport, SpeechError>`：
     - 模板变量暴露 `{{publish_manifest}}`、`{{platforms}}`（逗号分隔）、`{{plugin_dir}}`。
     - **非阻塞短握手契约**：插件启动器在后台分离运行本地桥接服务，主进程最多等待 15 秒完成扩展握手（或立即返回已拉起引导页状态），随后向 stdout 输出单行结构化 JSON（`{ "status": "session_accepted" | "launched_waiting_extension" | "failed", "launch_url": "...", "bridge_pid": 12345, "port": 54321, "platforms_queued": [...] }`）并**立即退出**。这样 `run_publish_plugin` 可继续安全复用同步 `Command::output()`，绝不阻塞 `McpHttpServer` 单线程或 GUI 主线程，也绝不触发 60 秒 MCP 超时。
2. **`crates/app-egui/src/main.rs` & `agent_cli.rs`**：
   - 新增三个 Clap 命令/选项：
     - `colliecut publish-kit <PROJECT_OR_STORYBOARD_OR_DIR> [--video <MP4>] [--out-dir <DIR>] [--platforms douyin,xiaohongshu,weixin_channels,bilibili] [--overwrite]`：
       - **输入与无副作用规则**：支持传入 `.ccut.json`、`storyboard.json` 或作品目录；未显式传 `--video` 时自动发现同目录的 `*_MV.mp4` / 最新 `.mp4`（找不到则明确报错提示先渲染或传入 `--video`，保持 `publish.json` 中 `video` 必填）。绝不触发 TTS 或音频编译——若有 `.ccut.json` 则走 GPU 帧采样，仅有 `storyboard.json` + MP4 时直接通过 `media-engine` 从成片 MP4 抽帧派生封面。
       - **重跑无损合并**：若目标目录已存在 `publish/publish.json`，默认**保留人工/AI 已写好的 `platforms.*` 差异文案**，仅刷新 `video`、`covers` 与 `compliance` 字段（传 `--overwrite` 才整体重置）。
     - `colliecut publish <PUBLISH_JSON> [--plugin <ID>] [--platforms <LIST>] [--chrome-profile <PROFILE>] [--skip-check]`：校验 `publish.json` 并调用 `PluginCategory::Publish` 插件拉起 Chrome。
     - `colliecut --setup-publish`（对齐 `--setup-tts`）：将随应用分发的 `chrome_draft_publisher` 完整插件包（含 `.json`、`scripts/` 和 `chrome_draft_publisher_ext/`）同步到用户可稳定访问的 `default_plugins_dir()`，并打印 Chrome 加载扩展所需的绝对目录路径。
3. **`crates/mcp-server/src/tools/`**：
   - `list_plugins` 的 `category` 参数新增支持 `"publish"`。
   - 新增两个 MCP 工具：
     - `prepare_publish_kit`：从当前打开工程（或指定路径）生成多比例封面 + 初始/合并后的 `publish.json` + 预检报告，返回上下文（歌词摘要、标题、时长、封面路径），供 AI Agent 紧接着写出分平台差异化文案。
     - `publish_video`：支持直接通过结构化参数传入 `platforms` 差异文案与元数据（自动写入/更新 `publish.json`），运行合规预检并调用 `Publish` 插件立即返回 `launch_url` 与会话状态。这样即便客户端没有外部文件写入工具（如内置 `magic-agent` 或纯 MCP 版 Claude Desktop）也能闭环完成文案写入与发布拉起。
4. **`crates/app-egui/src/ui/`**：
   - `plugins_modal.rs`：新增 `Publish` 分类徽章与筛选支持，提供**「安装/更新发布插件」**和**「打开 Chrome 扩展目录」**按钮（无需用户手动去翻应用包）。
   - `export_modal.rs`（Phase 1 保持轻量）：导出成功后展示**「打开导出目录」** + **「一键发送到浏览器发布」**按钮——若目录已有 `publish/publish.json` 直接发送；若没有则基于片名/字幕自动生成默认发布包后直接拉起 Chrome。应用内 4 平台长文案可视化编辑弹窗明确延后至 Phase 2（按需再做）。
5. **跨平台打包补齐（`scripts/package-windows.ps1` & `scripts/package-linux.sh`）**：
   - 在 Phase 1 同步将 `plugins/` 打入 Windows 与 Linux 发行包（与 `scripts/package-macos.sh` 对齐），并统一由 `--setup-publish` / GUI 安装按钮同步到用户可读写的 `default_plugins_dir()`（避免 macOS `.app/Contents/Resources` 不可被 Chrome 文件选择器浏览以及应用更新覆盖扩展路径的问题）。
6. **内置 AI Skill (`skills/colliecut-publisher/SKILL.md`)**：
   - 教导 AI Agent 在剪辑导出完成后，自动调用 `prepare_publish_kit` → 基于歌词/脚本与平台调性为 4 个平台分别撰写高质量差异文案和标签 → 通过 `publish_video` 写入 `publish.json` 并校验封面与审核红线 → 拉起 Chrome 半自动预填。

---

### 5.6 官方插件：`chrome_draft_publisher`（本地桥接 + MV3 扩展）

目录布局（位于 `CollieCut/plugins/`，安装时随插件一起部署到 `default_plugins_dir()`）：

```text
plugins/
├── chrome_draft_publisher.json          # ColliePluginManifest (category: "publish")
├── scripts/
│   └── chrome_publish_bridge.py         # Python 3 标准库临时桥接服务（零外部依赖）
└── chrome_draft_publisher_ext/          # 纯原生 Chrome MV3 扩展（免构建，直接加载）
    ├── manifest.json
    ├── background.js                    # 会话调度、标签页顺序打开、状态回传
    ├── launch_bridge.js                 # 监听 127.0.0.1/launch 页，安全交接 session_token
    ├── hud.js / hud.css                 # 右上角通用发布助手浮窗与一键降级兜底 UI
    └── adapters/
        ├── common.js                    # DataTransfer 文件注入、React/Vue 安全输入派发、重试工具
        ├── douyin.js                    # Phase 1: 抖音创作者后台适配器
        ├── xiaohongshu.js               # Phase 1: 小红书创作者后台适配器
        ├── weixin_channels.js           # Phase 2: 微信视频号助手适配器
        └── bilibili.js                  # Phase 2: B站创作中心适配器
```

#### 本地桥接与 Chrome 扩展的安全握手协议与生命周期
为什么不用 Chrome Native Messaging？因为 Native Messaging 需要往系统目录写平台相关 Registry/Plist 并硬编码扩展 ID，对个人开发与用户安装都很折腾。改用**分离后台 + 一次性 Loopback Handoff**：
1. **双阶段进程分离（避免阻塞 CLI / MCP / GUI）**：
   - `chrome_publish_bridge.py` 入口作为轻量启动器，先以跨平台分离模式拉起后台 HTTP 服务子进程（Unix `start_new_session=True`，Windows `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS`），绑定 `127.0.0.1:0`（系统分配空闲端口），生成 32 字节随机 `token`，并只把 `publish.json` 里声明的视频与封面路径加入内存白名单。
   - 启动器随后定向拉起 **Google Chrome**（支持可选 `--chrome-profile` / `COLLIECUT_CHROME_PROFILE` 参数，默认当前/Default Profile；仅未找到 Chrome 时回退系统默认浏览器）打开 `http://127.0.0.1:<port>/launch?token=<token>`。
   - 启动器最多等待 **15 秒**监听后台服务收到扩展握手信号（`POST /handshake`）：握手成功则返回 `status: "session_accepted"`，超时未装扩展则返回 `status: "launched_waiting_extension"`，**立即向 stdout 输出单行 JSON 并退出**；后台桥接服务继续常驻，直到所有平台完成或空闲超过 15 分钟自动退出（任何 HUD 心跳、扫码登录后重试、文件拉取都会刷新空闲计时，也可在引导页点「结束本次会话」立即关闭）。
2. **首次引导与零配置降级**：
   - `/launch` 页面本身是本地引导页：如果用户尚未加载扩展，页面直接给出 3 步指引（打开 `chrome://extensions` → 开发者模式 → 加载 `default_plugins_dir()/chrome_draft_publisher_ext`）并内置「一键复制各平台文案」兜底；
   - 如果已安装扩展，`launch_bridge.js` 自动读取 `port` 与 `token`，发消息给 `background.js` 接管会话并回调 `POST /handshake`，引导页随即切换为**「发布进度总控台」**（实时展示各平台预填状态）。
3. **大视频文件传输机制**：
   - `background.js` 或各平台 content script 在 Chrome 扩展上下文中向 `http://127.0.0.1:<port>/file/video?token=<token>` 发起 `fetch`（扩展具有 `http://127.0.0.1/*` 权限，绕过网页自身 CSP），组装为 `File` 对象，通过 `DataTransfer` 赋值给平台页面的 `<input type="file">`，并触发 `change` 事件。
   - **大文件内存保护**：标签页按 **1.5 秒间隔串行启动注入**（前一个平台完成文件注入再触发下一个），避免 4 个标签页同时在内存里持有同一份大 MP4 Blob 导致内存飙升；若视频超过阈值（例如 500MB），在 HUD 中提示优先手动拖拽或确认内存充足。
4. **登录态检测与恢复**：
   - 每个平台适配器首先检测当前 URL/DOM 是否落在了登录/扫码页（如视频号未登录）；
   - 若未登录，HUD 清晰提示**「请先扫码登录，登录成功后点此【继续自动预填】」**，绝不盲目报错退出。
5. **绝对红线**：所有适配器代码严禁查询或触发各平台最终的“发布 / 立即投稿 / 发表”按钮点击事件；视频号/抖音/小红书/B站仅做到**文件上传 + 封面上传 + 标题/简介/标签填入 +（可选）存草稿**，最终发布由人工完成。

#### 通用浮窗兜底卡片（HUD）交互草图

```text
┌─────────────────────────────────────┐
│ 🐾 CollieCut 发布助手 · 小红书    [—]│
├─────────────────────────────────────┤
│ ✅ 登录态正常                        │
│ ✅ 视频已注入 (生日快乐_MV.mp4)      │
│ ✅ 封面已注入 (3:4 比例)             │
│ ✅ 标题已填入 (18/20 字)             │
│ ⚠️ 标签需手动确认   [📋 复制标签]    │
├─────────────────────────────────────┤
│ 降级快捷栏：                         │
│ [📋 标题] [📋 正文+标签] [🔄 重填]   │
├─────────────────────────────────────┤
│ 发前核对：                           │
│ ☐ 确认 3:4 首图裁切无遮挡            │
│ ☐ 勾选「AI 辅助生成」声明            │
│ ▶ 核对无误后请点击页面「发布」按钮   │
└─────────────────────────────────────┘
```

---

## 6. 分期落地计划（Phased Delivery）

该项目拆为两期，每期都能独立可用、独立验收：

### Phase 1（MVP 闭环：核心协议 + 发布包 + 抖音 & 小红书）
1. **CollieCut Core**：`PluginCategory::Publish`、`schemas/publish.schema.json`、多比例封面派生（`9:16` / `3:4` / `16:9`）、发前审核红线预检、`colliecut publish-kit` & `colliecut publish` CLI、MCP `prepare_publish_kit` & `publish_video` 工具、GUI Plugins/Export 入口。
2. **Skill**：新增 `skills/colliecut-publisher/SKILL.md`，支持 AI Agent 结合工程自动生成 4 平台差异化文案。
3. **官方插件 `chrome_draft_publisher`**：完成 `chrome_publish_bridge.py`、MV3 扩展骨架、通用 HUD 浮窗与降级快捷栏，以及 **抖音 + 小红书** 两个创作者后台的完整实测适配器。

### Phase 2（补齐 4 平台 + 体验打磨）
1. **视频号 & B站适配器**：补齐 `weixin_channels.js`（重点做好扫码过期检测与登录后一键继续）和 `bilibili.js`（分区/自制声明/标签回车录入/16:9 封面注入）。
2. **体验增强**：支持记住用户各平台常用默认配置（如固定合集名、默认原创/AI 声明偏好、默认固定标签如 `#低速滑行`），存储在本地配置文件（如 `~/.config/colliecut/publish_profile.json`）中，`publish-kit` 自动带入。

---

## 7. 决策归属（Decisions Made vs Left to Builder）

### 已确认的决策（用户拍板）
- 采用 **方案 A**（CollieCut 发布包 + 真实 Chrome 扩展半自动预填停在发布前，不自动点发布）。
- 以 **`PluginCategory::Publish` 插件形态** 接入 CollieCut，保持 Rust 剪辑核心零爬虫依赖。
- 采用 **自研轻量原生 MV3 Chrome 扩展 + 浮窗兜底卡片（HUD）**（而非强绑 MultiPost）。
- 首批目标平台为 **抖音、小红书、微信视频号、B站**，按两期交付（一期抖音+小红书，二期视频号+B站）。
- **一期 GUI 保持轻量**：导出后只做「一键发送到浏览器发布」快捷按钮，不在一期做应用内 4 平台长文案编辑器（如后续不顺手放二期）。
- **目标浏览器为 Google Chrome**：默认定向拉起 Google Chrome（支持可选 Profile 参数，未装 Chrome 时才回退系统默认浏览器）。

### 审阅后由我直接收敛的工程决策（供你阅读时一并核对）
- **桥接进程分离 + 15 秒短握手**：CLI/MCP 调用后立即拉起后台分离的 `127.0.0.1` 桥接服务，最多等 15 秒确认扩展接管即返回 JSON 退出（彻底避免阻塞 `McpHttpServer` 或超时），同时后台服务保活 15 分钟空闲超时以支撑视频号扫码恢复与 HUD 重试。
- **MCP `publish_video` 支持直接写入结构化文案**：因为 CollieCut MCP 没有通用写文件工具，让 `publish_video` 直接接收 `platforms` 差异文案并写盘，确保内置 `magic-agent` 与纯 MCP 客户端都能零外部依赖完成闭环。
- **插件包同步到稳定的 `default_plugins_dir()`**：新增 `colliecut --setup-publish` 与 GUI 一键部署，将扩展目录复制到用户可浏览的稳定目录（绕开 macOS `.app` 包 Chrome 无法选择的限制，升级 CollieCut 时原地更新、Chrome 只需点刷新），并同步补齐 Windows/Linux 打包脚本的 `plugins/` 分发。
- **`publish-kit` 零副作用 + 重跑无损合并**：不触发 TTS/音频重编译（缺 `.ccut.json` 时直接从成片 MP4 抽帧）；同一目录重跑 `publish-kit` 默认保留已写好的各平台差异文案，只刷新视频、封面与合规预检结果（`--overwrite` 才重置）。
- **内置 `skills/colliecut-publisher/SKILL.md`**：把“写差异化平台文案”交给 AI Agent，把“渲染多比例封面 + 审核校验 + 浏览器预填”交给确定性代码。
- **预检红线**：内置「卷一 / 第一幕」短剧词汇拦截，并支持用户自定义黑名单文件。

### 留给实现者（Builder）自行决定的细节
- 各平台创作者后台实时的具体 CSS 选择器、Shadow DOM 穿透写法与 React/Vue 受控输入框触发细节（需在实现时针对真实线上页面验证）。
- `publish-kit` 中 `3:4` Smart Top-Anchor Crop 的具体安全留白像素微调，以及 `16:9` 封面在无独立横屏图层时的毛玻璃排版细节。
- `export_modal.rs` 与 `plugins_modal.rs` 内的具体 egui 间距、图标与中英文案条目（`TextKey`）。
- 桥接服务进程空闲超时自动退出的具体时长（建议默认 15 分钟无活动自动退出，用户关闭引导页也可提前结束）。
