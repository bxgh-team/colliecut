<p align="center">
  <img src="assets/colliecut-icon-transparent.png" width="96" alt="CollieCut">
</p>

<h1 align="center">CollieCut</h1>

<p align="center">
  <strong>AI-Agent 原生可编程视频剪辑引擎 —— <em>实拍素材与多轨剪辑领域的 Remotion</em></strong><br>
  声明式 <code>storyboard.json</code> 编译器 · 74 个 MCP 工具 · 10× 智能分段增量渲染 · 时间线录音与语音 EQ · 硬件 WGSL 合成 · 60fps 实时审片 GUI
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="CHANGELOG.md">更新日志</a> · <a href="docs/USER_GUIDE.zh-CN.md">完整使用手册</a> · <a href="docs/AI_AGENT_GUIDE.zh-CN.md">AI Agent 接入指南（74 工具 MCP）</a> · <a href="examples/declarative_promo.storyboard.json">声明式分镜示例</a> · <a href="LICENSE">MIT 协议</a> · <a href="THIRD_PARTY_LICENSES.md">LGPL-2.1+ 合规声明</a>
</p>

<p align="center">
  <a href="https://github.com/bxgh-team/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">
    <img src="assets/colliecut-v03-launch-preview.jpg" width="920" alt="CollieCut 发布演示 —— 单次 GPU 多区去水印扫描对比、Storyboard 2.0、4 套电影字幕预设与 60fps 审片批注">
  </a><br>
  <sub><em>点击预览观看 49 秒 1080p60 <a href="https://github.com/bxgh-team/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">CollieCut 实战演示片</a> —— 全程由 CollieCut 自身通过 Storyboard 2.0 编译渲染（-14.8 LUFS / -1.4 dBFS True Peak）</em></sub>
</p>

---

## 为什么选择 CollieCut？

代码动效框架（如 Remotion）擅长用前端代码画图表和动态字幕，而传统 GUI 剪辑软件（剪映、Premiere、达芬奇）强依赖人工逐帧拖拽。**CollieCut 用单个 MIT 开源的 Rust + `wgpu` 引擎，直接打通实拍素材、桌面多轨精剪与 AI 编程智能体（Claude Code、Cursor、Codex、Antigravity）**：

- **声明式 Storyboard 2.0 编译器（`colliecut build`、MCP `apply_storyboard` 与 [`storyboard.schema.json`](schemas/storyboard.schema.json)）**：用一份纳入 Git 版本管理的 JSON 声明旁白与情感指令（内置 **128-bit 内容哈希 TTS 缓存**，未改动台词 `0ms` 复用）、单镜头 `duration: "auto" | <秒数>` 与 `speed_guard` 变速保护、`source_end` 硬防串镜边界、**单镜头最多 4 区域同时 WGSL GPU 去水印**、**GPU 原生 `contain_blurred_bg`**（17 采样径向毛玻璃虚化背景 + 100% 不裁切原画）、`V2`/`V3` 画中画与绿幕浮层、跨平台纯 Rust **内联/外部 SVG（`resvg`）**、**10 种实时 WGSL 转场**、**6 种实时氛围特效**（`bloom`/`light_leak`/`chromatic_aberration`/`glitch`/`camera_shake`/`vhs`）、**6 种 GPU 文字动效**、纯 Rust 程序化音效、4 套电影字幕预设、`-14 LUFS` + **`-1.5 dBFS` 4× True-Peak Limiter** 母带混音，以及自动 GPU 调色封面生成。
- **无损四边 GPU 裁切、8 手柄画布操控器与硬件 WGSL 混合模式**：在 60fps 实时监视器上通过 **8 手柄画布 Gizmo** 直接拖拽 4 条白边裁切画面、拖拽 4 个角等比缩放、拖拽中心移动（带磁性居中对齐参考线），或使用右侧属性面板一键对称比例裁切预设（`16:9` / `3:4` / `1:1` / `9:16`）；多轨图层支持硬件 WGSL **混合模式**（`Normal` 正常 / `Multiply` 正片叠底 / `Screen` 滤色 / `Add` 线性减淡），预览与导出 1:1 一致。
- **时间线直录配音与纯 Rust 语音清理 / 3 段 EQ**：通过非模态悬浮**配音录音栏**直接在时间线录制 48 kHz 旁白（实时 16 段电平表、倒计时、时间线实时波形覆盖、窗口化 BGM 自动闪避，以及一键 **`清晰人声 (Clear Voice)`** 自动增强）。零外部依赖的纯 Rust 48 kHz **语音清理**（Butterworth 高通去低频隆隆声 + 平滑 RMS 噪声门）与 **3 段 RBJ Biquad 均衡器**（`120 Hz` / `2.5 kHz` / `8 kHz`）提供预设（`Off` / `Clear Voice` / `Warm Podcast` / `Background Music`），实时播放与导出完全一致。
- **高效精剪体验、`Q`/`W` 波纹修剪与独立 `T1..Tn` 字幕轨**：支持 **`Q`/`W` 波纹修剪**（自动保持音画同步）、时间线框选、复制/粘贴片段与粘贴特效调色属性、时间线直拖转场时长手柄与关键帧菱形、多片段选区整体变速、**一键 AI 分离人声/伴奏（`demucs_vocals`）**，以及独立顶层 **`T1..Tn` 字幕轨**（可搜索系统 CJK 字体选择器、同轨一键样式同步与时间轴双向联动字幕编辑器）。
- **毫秒级定点手术修改与 10× 智能分段增量渲染**：当用户说“第 28 秒这里改一下”时，AI 通过 `colliecut inspect`（或 MCP `inspect_at`）秒查精确片段与实渲帧，用 `colliecut patch`（或 MCP `patch_clip`）原地手术级修改，用 `--preview-range` 快速验证局部片段，用 `colliecut audit` 或批量 `colliecut ingest --strip-audio --qc-grid` 完成素材体检，最后用 **`--smart-render`** —— 凭借无 UUID 语义分段哈希（`colliecut_smart_seg_v2`）、共享 GPU/解码器/PCM 会话与纯 LGPL `libavformat` 无损拼接实现**最高 10 倍增量渲染提速**。
- **参数化 SVG 品牌画框模板与全局素材库**：内置 `cinema_frame`（竖屏 9:16）、`cinema_frame_horizontal`（横屏 16:9 深色/米白/极简主题）与 `story_card` 参数化 SVG 模板（`colliecut templates` / `render-template`，OpenType 精确测量中文字宽）；内置 SQLite 零拷贝**全局素材库（`colliecut library`）**，基于路径无关的 `fast_content_hash` 支持 `library://` 引用及去水印区域自动记忆继承。
- **多平台草稿一键发布与自动版本更新检查**：通过 `colliecut publish-kit` 自动派生 `9:16` / `3:4` / `16:9` 封面并执行合规红线校验（[`publish.schema.json`](schemas/publish.schema.json)），通过 `colliecut publish` 或 GUI **立即发布草稿** 按钮直发抖音 / 小红书 / 微信视频号 / B 站草稿箱；内置非阻塞 GitHub Release **自动更新检查**（顶栏 `↑ vX.Y.Z` 提示胶囊与设置页手动检查）。
- **可配置 60fps 实时伴随审片 GUI（`--gui-mode review|live` + `--watch` 自动跳转）**：保持 `colliecut --project edit.ccut.json --watch` 打开（或在编译时传入 `--gui-mode review`），AI 每次修改后监视器**自动将播放头精准跳转到刚修改的那一帧**。右侧精简 4 分页属性面板（`基础/裁切`、`调色`、`音频`、`特效`）、监视器实时立体声 VU 电平表，以及自带自动截图（`review_pins/`）的**审片批注**可一键复制回传给 AI Agent。
- **74 个原子 MCP 工具 + 5 大场景 Skills 矩阵 + 开放插件生态**：一条命令完成环境诊断、Skills 安装与 MCP 接入（`doctor` / `--install-skills` / `--install-mcp all`），内置与随附 **20 款开放插件**，覆盖本地 SOTA 开源语音模型（**Qwen3-TTS 1.7B MLX**、**Kokoro-82M MLX**、**Chatterbox Turbo**、**CosyVoice**、**IndexTTS2**、**Fish Speech**）、**Edge Neural**、**阿里云百炼**、**4 区域 WGSL GPU / LaMa 去水印**、**Demucs 人声分离**、**Mixkit / Pexels** 素材检索、**Motion Render 动效插件**与 **Chrome 草稿发布插件**。
- **零代理 4K 硬解硬编 & 严格 MIT + LGPL-2.1+ 边界**：跨平台原生硬件加速（VideoToolbox / MediaFoundation / NVENC / VAAPI），动态链接 LGPL FFmpeg 8.x（零 `libx264`/`libx265` GPL 依赖），支持导出 FCPXML v1.10、CMX 3600 EDL、SRT 与 ASS。

---

## 30 秒 AI Agent & 开发者极速上手

### 一行命令安装（macOS Apple Silicon / Linux x64）

```bash
curl -fsSL https://raw.githubusercontent.com/bxgh-team/colliecut/main/scripts/install.sh | sh
```
*（Windows x64 请前往 [GitHub Releases](https://github.com/bxgh-team/colliecut/releases/latest) 下载 `CollieCut-Setup-x64.exe` 或绿色便携包；Homebrew Cask 配方见 [`packaging/homebrew/colliecut.rb`](packaging/homebrew/colliecut.rb)。）*

### 接入 AI 编程助手并编译你的第一条视频

```bash
# 1. 输出 JSON 格式环境诊断（GPU、ASR、MLX 运行时、插件与 Skills 就绪状态）
colliecut doctor

# 2. 一键安装全部 5 套官方剪辑与发布 Skills 到 ~/.agents/skills/（以及 ~/.claude/skills/）
colliecut --install-skills

# 3. 一键注册 CollieCut 74 工具 MCP 到 Claude Code / Cursor / Codex / Antigravity
colliecut --install-mcp all

# （可选）一键配置本地 SOTA 开源配音或 Chrome 多平台草稿发布插件
colliecut --setup-tts qwen3
colliecut --setup-publish

# 4. 批量导入原始片段（无损剔除 AI 幻觉音轨、生成带编号 N×3 质检网格与 assets_manifest.json）
colliecut ingest raw_clips/ --strip-audio --qc-grid qc_grid.jpg --out-manifest assets_manifest.json

# 5. 或对单条素材抽帧并叠加 0.1 归一化 UV 坐标网格（精准读出水印 Delogo [x, y, w, h]）
colliecut --contact-sheet raw_clip.mp4 --count 6 --grid --out audit_grid.jpg

# 6. 编译声明式分镜 -> 10× 智能分段增量渲染 -> 自动弹出 60fps 实时审片 GUI
colliecut build examples/declarative_promo.storyboard.json \
  --critique-fix \
  --save-out promo.ccut.json \
  --smart-render \
  --render promo.mp4 \
  --gui-mode review

# 7. 定点修改第 28 秒、局部预览、增量重渲与成品体检
colliecut inspect promo.ccut.json 28.0 --out check_28s.jpg
colliecut patch promo.ccut.json '{"clip_id":"clip_3","fit_mode":"contain_blurred_bg","title_text":"修改后的标题"}'
colliecut --project promo.ccut.json --preview-range 26.5:30.0 --render preview_28s.mp4
colliecut --project promo.ccut.json --smart-render --render promo.mp4
colliecut audit promo.mp4 --grid --out final_qc.jpg
```

### 核心 CLI 子命令一览

CollieCut 提供 15 个现代子命令（同时完整向后兼容 `--flag` 调用与 `colliecut --version`）：

| 子命令 | 用途 |
| --- | --- |
| `build` / `patch` / `inspect` | 编译 `storyboard.json`、原地手术级修改片段、检查任意时间点的片段与实渲帧 |
| `ingest` / `audit` / `search-media` | 批量入库静音并生成质检网格与清单、一站式音画响度体检、免费素材检索下载 |
| `align-lyrics` / `motion` | 歌曲/旁白歌词强制对齐（支持 Demucs 人声分离）与外部动效引擎渲染（如 Remotion） |
| `render-svg` / `templates` / `render-template` | 跨平台 SVG 光栅化，列出或渲染参数化模板（`cinema_frame`、`cinema_frame_horizontal`、`story_card`） |
| `library`（`config`/`add`/`remove`/`roots`/`scan`/`search`/`remember`） | 管理零拷贝全局素材库与基于 `fast_content_hash` 的标签/去水印跨项目记忆 |
| `publish-kit` / `publish` | 生成 9:16/3:4/16:9 封面与合规 `publish.json`，并唤起多平台草稿发布插件 |
| `doctor` | 输出 GPU、ASR、MLX 运行时、插件与 Skills 的结构化 JSON 环境诊断 |

---

## 5 大场景 AI Skills 矩阵（`skills/`）

| Skill | 适用场景 | 核心工作流 |
| --- | --- | --- |
| [`colliecut-video-editor`](skills/colliecut-video-editor/SKILL.md) | 通用商业短片、纪录片、Vlog 与社媒成片 | `doctor` 预检 -> `--contact-sheet --grid` 网格审片 -> 原生 SVG 与品牌画框 -> `storyboard.json` 声明式编译 -> `audit` 音画质检 |
| [`colliecut-product-promo`](skills/colliecut-product-promo/SKILL.md) | SaaS / App / 开源项目 30–50 秒发布宣传片 | 三幕式商业节奏（Hook / 产品实证 / 品牌尾板）、录屏去死寂帧、Qwen3-TTS 情感指令、`-14 LUFS` 混音 |
| [`colliecut-talking-head`](skills/colliecut-talking-head/SKILL.md) | 口播、播客、访谈、教程与 9:16 竖屏短视频 | WhisperKit/Whisper 语音转写、`cut_silences` 剪静音与语气词、主体追踪 `auto_reframe(9:16)`、逐字高亮卡拉 OK 字幕 |
| [`colliecut-remotion-bridge`](skills/colliecut-remotion-bridge/SKILL.md) | Remotion / HTML 数据动效 + 实拍镜头混剪 | 动效卡与实拍镜头混编、`V2` 圆角画中画 / WGSL 绿幕抠像，实拍独立挂载 LUT 不污染品牌色 |
| [`colliecut-publisher`](skills/colliecut-publisher/SKILL.md) | 多平台视频发布（抖音 / 小红书 / 视频号 / B 站） | 9:16/3:4/16:9 多比例封面派生、分平台差异化文案、合规红线拦截、Chrome 草稿箱一键分发 |

---

## 从源码构建

### 环境要求

- Rust 工具链（Edition 2024 / Rust 1.85+）
- FFmpeg 8.x 动态开发库（分发构建请使用严格 LGPL 版本）

### macOS（Apple Silicon / Intel）

```bash
brew install ffmpeg@8 pkg-config
FFMPEG_DIR="$(brew --prefix ffmpeg@8)" PKG_CONFIG_PATH="$(brew --prefix ffmpeg@8)/lib/pkgconfig" \
  cargo run --release -p app-egui --bin colliecut
```

### Windows（x64）

```powershell
.\scripts\setup-windows-ffmpeg-lgpl.ps1
$env:FFMPEG_DIR = "$PWD\vendor\ffmpeg-win64-lgpl"
$env:PATH = "$PWD\vendor\ffmpeg-win64-lgpl\bin;$env:PATH"
cargo run --release -p app-egui --bin colliecut
```

### Linux（x64）

```bash
sudo apt-get update && sudo apt-get install -y \
  pkg-config libavcodec-dev libavformat-dev libavutil-dev \
  libavfilter-dev libavdevice-dev libswscale-dev libswresample-dev \
  libasound2-dev libxkbcommon-dev libwayland-dev
cargo run --release -p app-egui --bin colliecut
```

---

## 伴随审片 GUI 快捷键速查

在 CollieCut 窗口内随时按 `?`、`F1` 或 `⌘/`（Windows/Linux 为 `Ctrl+/`）可打开交互式快捷键速查表。

| 分类 | 快捷键（macOS / Win & Linux） | 功能 |
| --- | --- | --- |
| **播放与导航** | `Space` / `J` `K` `L` | 播放/暂停 · 倒放/暂停/快进穿梭 |
| | `←` / `→` · `↑` / `↓` · `Home` / `End` | 逐帧步进 · 跳转上/下一个剪辑点 · 首帧/尾帧 |
| **剪辑工具** | `V` / `B` / `S` / `N` | 选择 · 剃刀 · 播放头分割 · 磁性吸附 |
| | `Q` / `W` | 波纹修剪起点 / 波纹修剪终点至播放头 |
| | `Del` / `⇧Del` · `⌘D` · `A` | 删除 / 波纹删除 · 复制片段 · 向后全选 |
| | `⌘C` / `⌘V` / `⌘⇧V` · `⌘A` | 复制 · 粘贴 · 粘贴特效与调色属性 · 全选 |
| | `I` / `O` / `⌥X` · `M` | 入/出点区间 · 清除区间 · 添加标记 |
| **工程与 AI** | `⌘N` / `⌘O` / `⌘I` / `⌘S` / `⌘E` | 新建 · 打开 · 导入 · 保存 · 导出 |
| | `⌘Z` / `⌘⇧Z` · `⌘K` · `⌘,` | 撤销/重做 · 打开/关闭 `✦ Magic` 面板 · 设置 |

---

## LGPL 合规校验与跨平台打包

CollieCut 严格遵循 **MIT 主程序 + LGPL-2.1+ FFmpeg 动态库** 边界（详见 [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)）：

```bash
# 校验源码与发行包不含 GPL 编码器（libx264/libx265）
./scripts/verify-lgpl.sh --source-only
./scripts/verify-lgpl.sh --binary target/dist/CollieCut.app --ffmpeg "$(which ffmpeg)"

# macOS：构建自包含 CollieCut.app（含 LGPL Frameworks 与 skills/）与 .dmg
./scripts/package-macos.sh --strict-lgpl
```

```powershell
# Windows：生成便携 ZIP 与安装程序
.\scripts\package-windows.ps1 -BuildInstaller
```

```bash
# Linux：生成自包含发行压缩包
./scripts/package-linux.sh --strict-lgpl
```

---

## 开源协议

- **CollieCut 主程序**：[MIT License](LICENSE) © 2026 CollieCut Contributors
- **随附 FFmpeg 动态库**：LGPL-2.1-or-later（详见 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)）
