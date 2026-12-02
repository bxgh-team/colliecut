<p align="center">
  <img src="assets/colliecut-icon-transparent.png" width="96" alt="CollieCut">
</p>

<h1 align="center">CollieCut</h1>

<p align="center">
  <strong>AI-Agent 原生可编程视频剪辑引擎 —— <em>实拍素材与多轨剪辑领域的 Remotion</em></strong><br>
  声明式 <code>storyboard.json</code> 编译器 · 62 个 MCP 工具 · 智能分段增量渲染 · 毫秒级定点手术修改 · 60fps 实时审片 GUI
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="CHANGELOG.md">更新日志 (v0.4.0)</a> · <a href="docs/USER_GUIDE.zh-CN.md">完整使用手册</a> · <a href="docs/AI_AGENT_GUIDE.zh-CN.md">AI Agent 接入指南（62 工具 MCP）</a> · <a href="examples/declarative_promo.storyboard.json">声明式分镜示例</a> · <a href="LICENSE">MIT 协议</a> · <a href="THIRD_PARTY_LICENSES.md">LGPL-2.1+ 合规声明</a>
</p>

<p align="center">
  <a href="https://github.com/johnathonstarkwill-jpg/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">
    <img src="assets/colliecut-v03-launch-preview.jpg" width="920" alt="CollieCut v0.3.0 发布演示 —— 单次 GPU 多区去水印扫描对比、Storyboard 2.0、4 套电影字幕预设与 60fps 审片批注">
  </a><br>
  <sub><em>点击预览观看 49 秒 1080p60 <a href="https://github.com/johnathonstarkwill-jpg/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">CollieCut v0.3.0 实战演示片</a> —— 全程由 CollieCut 自身通过 Storyboard 2.0 编译渲染（-14.8 LUFS / -1.4 dBFS True Peak）</em></sub>
</p>

---

## 为什么选择 CollieCut？

代码动效框架（如 Remotion）擅长用前端代码画图表和动态字幕，而传统 GUI 剪辑软件（剪映、Premiere、达芬奇）强依赖人工逐帧拖拽。**CollieCut 用单个 MIT 开源的 Rust + `wgpu` 引擎，直接打通实拍视频素材与 AI 编程智能体（Claude Code、Cursor、Codex、Antigravity）**：

- **声明式 Storyboard 2.0 编译器（`--build`、MCP `apply_storyboard` 与 [`storyboard.schema.json`](schemas/storyboard.schema.json)）**：用一份纳入 Git 版本管理的 JSON 声明旁白与情感指令（内置 **128-bit 内容哈希 TTS 缓存**，未改动台词 `0ms` 零重新合成）、`source_end` 硬防串镜边界、**单镜头最多 4 区域同时 WGSL GPU 去水印（`delogos[]`）**、**GPU 原生 `fit_mode: "contain_blurred_bg"`**（17 采样双环径向毛玻璃虚化背景 + 100% 不裁切原画，横屏转 9:16 竖屏一步到位）、`V2`/`V3` 画中画与绿幕浮层（`overlays[]`）、纯 Rust 程序化音效（`whoosh`/`riser`/`pop`/`chime`）、4 套电影字幕预设（`cinema_minimal` / `viral_pop` / `clean_box` / `editorial_gold`），以及 `-14 LUFS` + **`-1.5 dBFS` 4× True-Peak Limiter** 母带级导出。
- **毫秒级定点手术修改与智能分段增量渲染（`v0.4.0`）**：当用户说“第 28 秒这里改一下”时，AI 不再从头重做。通过 `--inspect-at 28.0`（或 MCP `inspect_at`）秒查该时刻精确片段 ID 与实渲帧，用 `--patch`（或 MCP `patch_clip`）原地手术级修改，用 `--preview-range 26.5:30.0` 1–2 秒导出局部预览，再用 **`--smart-render`** 对帧对齐、转场安全的分段哈希校验，仅重渲脏段并通过纯 LGPL `libavformat` 零重编码无损拼接（**实测提速 5–15 倍**）。
- **可配置 60fps 实时伴随审片 GUI（`--gui-mode review|live` + 自动跳转定位 + 审片批注）**：在 `--build` 或 `--patch` 时通过 `--gui-mode review` 按需弹出 60fps 审片窗（批量/CI 默认 `headless` 静默）；AI 每次修改保存后，监视器通过 `.focus.json` 与自动 diff **将播放头精准跳转到刚修改的那一帧**并弹出状态提示。支持画布直拖 4 区域去水印框、切换 Fit / Blurred BG 适配模式、以及导出时间码**审片批注（Markdown / `.review.json`）**给 AI 精准返工。
- **`0.1` 归一化 UV 网格接触表（`--contact-sheet --grid` 与 `look_at_media`）**：直接给视觉大模型输出带 `.2/.4/.6/.8` 琥珀网格与 `.5` 中心十字线的抽帧图，一次看图即可精准读出水印 `[x, y, w, h]` 与标题位置，告别盲猜坐标。
- **62 个原子 MCP 工具 + 4 大场景 Skills 矩阵**：一条命令完成环境诊断、Skills 安装与 MCP 接入（`--doctor` / `--install-skills` / `--install-mcp`），内置商业宣传片、口播/播客竖屏切片、通用成片剪辑以及 Remotion 动效混剪 4 套专业工作流。
- **16 款开放 TTS 与 GPU 去水印插件生态**：原生支持本地 SOTA 开源语音模型（**Qwen3-TTS 1.7B MLX** 自然语言情感控制、**Kokoro-82M MLX**、**Chatterbox Turbo**、**CosyVoice**、**IndexTTS2**、**Fish Speech**）、**Edge Neural**、**阿里云百炼**，以及 **60fps 4 区域 WGSL GPU 边缘修复 / 柔化模糊 / 马赛克去水印**。
- **零代理 4K 硬解硬编 & 严格 MIT + LGPL-2.1+ 边界**：跨平台原生硬件加速（VideoToolbox / MediaFoundation / NVENC / VAAPI），动态链接 LGPL FFmpeg 8.1+（零 `libx264`/`libx265` GPL 依赖），支持导出 FCPXML v1.10、CMX 3600 EDL、SRT 与 ASS。

---

## 30 秒 AI Agent & 开发者极速上手

### 一行命令安装（macOS Apple Silicon / Linux x64）

```bash
curl -fsSL https://raw.githubusercontent.com/johnathonstarkwill-jpg/colliecut/main/scripts/install.sh | sh
```
*（Windows x64 请前往 [GitHub Releases](https://github.com/johnathonstarkwill-jpg/colliecut/releases/latest) 下载 `CollieCut-Setup-x64.exe` 或绿色便携包；Homebrew Cask 配方见 [`packaging/homebrew/colliecut.rb`](packaging/homebrew/colliecut.rb)。）*

### 接入 AI 编程助手并编译你的第一条视频

```bash
# 1. 输出 JSON 格式环境诊断（GPU、ASR、MLX 运行时、16 款插件就绪状态与推荐配音引擎）
colliecut --doctor

# 2. 一键安装全部 4 套官方剪辑 Skills 到 ~/.agents/skills/（以及 ~/.claude/skills/）
colliecut --install-skills

# 3. 一键注册 CollieCut 62 工具 MCP 到 Claude Code / Cursor / Codex / Antigravity
colliecut --install-mcp all

# （可选）一键配置本地 SOTA 开源配音运行时（Apple Silicon Qwen3-TTS 1.7B MLX）
colliecut --setup-tts qwen3

# 4. 抽帧并叠加 0.1 归一化 UV 坐标网格（精准读出水印 Delogo [x, y, w, h]）
colliecut --contact-sheet raw_clip.mp4 --count 6 --grid --out audit_grid.jpg

# 5. 编译声明式分镜 -> 智能分段增量渲染 -> 自动弹出 60fps 实时审片 GUI
colliecut --build examples/declarative_promo.storyboard.json \
  --critique-fix \
  --save-out promo.ccut.json \
  --srt promo.srt \
  --smart-render \
  --render promo.mp4 \
  --gui-mode review

# 6. 定点修改第 28 秒（审片窗播放头自动跳转定位，仅重渲脏段无损拼接）
colliecut --project promo.ccut.json --inspect-at 28.0 --out check_28s.jpg
colliecut --project promo.ccut.json --patch '{"clip_id":"clip_3","fit_mode":"contain_blurred_bg","title_text":"修改后的标题"}'
colliecut --project promo.ccut.json --preview-range 26.5:30.0 --render preview_28s.mp4
colliecut --project promo.ccut.json --smart-render --render promo.mp4
```

---

## 4 大场景 AI Skills 矩阵（`skills/`）

| Skill | 适用场景 | 核心工作流 |
| --- | --- | --- |
| [`colliecut-video-editor`](skills/colliecut-video-editor/SKILL.md) | 通用商业短片、纪录片、Vlog 与社媒成片 | `--doctor` 预检 -> `--contact-sheet --grid` 网格审片 -> 关键决策确认 -> `storyboard.json` 声明式编译 -> 视觉与音频质检 |
| [`colliecut-product-promo`](skills/colliecut-product-promo/SKILL.md) | SaaS / App / 开源项目 30–50 秒发布宣传片 | 三幕式商业节奏（Hook / 产品实证 / 品牌尾板）、录屏去死寂帧、Qwen3-TTS 情感指令、`-14 LUFS` 混音 |
| [`colliecut-talking-head`](skills/colliecut-talking-head/SKILL.md) | 口播、播客、访谈、教程与 9:16 竖屏短视频 | WhisperKit/Whisper 语音转写、`cut_silences` 剪静音与语气词、主体追踪 `auto_reframe(9:16)`、逐字高亮卡拉 OK 字幕 |
| [`colliecut-remotion-bridge`](skills/colliecut-remotion-bridge/SKILL.md) | Remotion / HTML 数据动效 + 实拍镜头混剪 | 动效卡与实拍镜头混编、`V2` 圆角画中画 / WGSL 绿幕抠像，实拍独立挂载 LUT 不污染品牌色 |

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
| | `←` / `→` · `↑` / `↓` | 逐帧步进 · 跳转上/下一个剪辑点 |
| **剪辑工具** | `V` / `B` / `S` / `N` | 选择 · 剃刀 · 播放头分割 · 磁性吸附 |
| | `Del` / `⇧Del` · `⌘D` | 删除 / 波纹删除 · 复制选中片段 |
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
