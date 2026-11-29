<p align="center">
  <img src="assets/colliecut-icon-transparent.png" width="96" alt="CollieCut">
</p>

<h1 align="center">CollieCut</h1>

<p align="center">
  <strong>极简跨平台 Rust AI 视频剪辑器 · 原生支持 DeepSeek V4.1 多模态与 MCP</strong>
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="docs/USER_GUIDE.zh-CN.md">完整使用手册</a> · <a href="docs/AI_AGENT_GUIDE.zh-CN.md">AI Agent 接入指南（57 工具 MCP）</a> · <a href="LICENSE">MIT 协议</a> · <a href="THIRD_PARTY_LICENSES.md">LGPL-2.1+ FFmpeg 合规声明</a>
</p>

<p align="center">
  <sub>深色应用图标预览：<a href="assets/colliecut-icon.png"><code>assets/colliecut-icon.png</code></a></sub>
</p>

---

## 核心特性

- **零代理 4K 硬件编解码**：跨平台原生硬解与硬编（macOS VideoToolbox、Windows MediaFoundation / NVENC / QSV / AMF、Linux VAAPI / NVENC），H.264 软件回退采用 BSD-2-Clause 的 `libopenh264`，HEVC 仅使用硬件编码。
- **8 款内置 3D 胶片 LUT**：基于 `wgpu` 的实时 GPU 调色与合成引擎，内置 8 款电影感预设（`Warm film`、`Golden hour`、`Film print`、`Teal and orange`、`Pastel`、`Bleach bypass`、`Mono`、`Cool night`），支持曝光、对比度、饱和度、色温、暗角与文字叠加。
- **磁性时间线体验**：非破坏性 `.ccut.json` 工程文件、磁性吸附参考线、剃刀/分割、波纹删除、拖动播放头实时时间码胶囊、视频胶片缩略图与对称音频波形。
- **原生 DeepSeek V4.1 与 OpenAI 兼容 Magic AI（`✦ Magic`）**：多模态智能剪辑助手，内置 **Draft 隔离草稿预览**、SQLite FTS5 视觉画面笔记索引、`@` 片段引用，以及 **一键应用 / 撤销**。
- **离线 FFT 卡点自动剪辑**：纯本地节拍检测与能量分析（`media-analyzer` + `auto-planner`），无需上传素材即可一键按音乐节拍自动卡点成片。
- **内置本地 MCP 服务（`Streamable HTTP` + `--mcp` Stdio 桥接）**：内置本地 HTTP MCP 服务（`http://127.0.0.1:17865/mcp`），并支持通过 `colliecut --mcp` 接入 Claude Desktop、Cursor 等外部 AI Agent。
- **清晰的开源协议边界**：CollieCut 主体采用 **MIT 协议**，以动态链接方式调用 **LGPL-2.1+ FFmpeg** 共享库，运行时与发行包严格禁止 `libx264` / `libx265` 等 GPL 依赖。

---

## 快速开始

### 环境要求

- Rust 工具链（Edition 2024 / Rust 1.85+）
- FFmpeg 8.x 动态开发库（分发构建请使用严格 LGPL 版本）

### macOS（Apple Silicon / Intel）

```bash
# 1. 安装 FFmpeg（本地开发；正式发版请使用严格 LGPL 编译的 FFmpeg）
brew install ffmpeg pkg-config

# 2. 编译并启动 CollieCut
cargo run --release -p app-egui --bin colliecut
```

直接打开已有工程：

```bash
./target/release/colliecut --project /path/to/project.ccut.json
```

### Windows（x64）

```powershell
# 1. 自动下载并校验严格 LGPL 版 FFmpeg 8.x 动态库至 vendor\ffmpeg-win64-lgpl
.\scripts\setup-windows-ffmpeg-lgpl.ps1

# 2. 设置编译与运行环境变量
$env:FFMPEG_DIR = "$PWD\vendor\ffmpeg-win64-lgpl"
$env:PATH = "$PWD\vendor\ffmpeg-win64-lgpl\bin;$env:PATH"

# 3. 编译并启动 CollieCut
cargo run --release -p app-egui --bin colliecut
```

### Linux（x64）

```bash
# 1. 安装 FFmpeg 动态开发库与依赖（以 Debian/Ubuntu 为例）
sudo apt-get update && sudo apt-get install -y \
  pkg-config libavcodec-dev libavformat-dev libavutil-dev \
  libavfilter-dev libavdevice-dev libswscale-dev libswresample-dev \
  libasound2-dev libxkbcommon-dev libwayland-dev

# 2. 编译并启动 CollieCut
cargo run --release -p app-egui --bin colliecut
```

---

## DeepSeek V4.1 与 MCP 配置

### Magic AI（`✦ Magic`）设置

在应用内按 `⌘,`（Windows/Linux 为 `Ctrl+,`）打开设置，或在环境变量中配置 `DEEPSEEK_API_KEY`：

- **服务商预设**：`DeepSeek V4.1`（也兼容任意 OpenAI 格式接口）
- **Base URL**：`https://api.deepseek.com/v1`
- **默认模型**：`deepseek-flash`
- **密钥环境变量**：`DEEPSEEK_API_KEY`

### MCP 客户端接入（Claude Desktop / Cursor）

CollieCut 运行时会在 `http://127.0.0.1:17865/mcp` 启动本地 Streamable HTTP MCP 服务。
对于 **Claude Desktop** 或 **Cursor** 等 stdio MCP 客户端，可直接配置 `colliecut --mcp`（自动桥接到正在运行的窗口，或通过 `--project` 独立操作工程文件）：

```json
{
  "mcpServers": {
    "colliecut": {
      "command": "/path/to/colliecut",
      "args": ["--mcp"]
    }
  }
}
```

`--mcp` 可选参数：
- `--project /path/to/edit.ccut.json` — 无界面独立打开并编辑指定工程
- `--mcp-endpoint http://127.0.0.1:17865/mcp` — 自定义本地 HTTP 桥接地址

---

## 快捷键速查

在 CollieCut 中随时按 `?`、`F1` 或 `⌘/`（`Ctrl+/`）可打开交互式快捷键速查表。

| 分类 | 快捷键（macOS / Win & Linux） | 功能 |
| --- | --- | --- |
| **播放与导航** | `Space` | 播放 / 暂停 |
| | `J` / `K` / `L` | 倒放 / 暂停 / 快进穿梭 |
| | `←` / `→` | 后退 / 前进一帧 |
| | `↑` / `↓` | 跳转到上一个 / 下一个剪辑点 |
| | `Home` / `End` | 跳转到时间线开头 / 结尾 |
| **剪辑工具** | `V` / `B` | 选择工具 / 剃刀工具 |
| | `S` / `N` | 播放头处分割 / 开关磁性吸附 |
| | `Del` / `⇧Del`（`Shift+Del`） | 删除 / 波纹删除 |
| | `⌘D`（`Ctrl+D`） | 复制选中片段 |
| | `I` / `O` / `⌥X`（`Alt+X`） | 设为入点 / 设为出点 / 清除区间 |
| | `M` | 添加时间线标记 |
| **时间线缩放** | `⌘+` / `⌘-`（`Ctrl+=` / `Ctrl+-`） | 放大 / 缩小时间线 |
| | `⌘0`（`Ctrl+0`） | 缩放至适配全片 |
| | `⌘ + 滚轮`（`Ctrl + 滚轮`） | 滚轮平滑缩放 |
| **工程与 AI** | `⌘N` / `⌘O` / `⌘I`（`Ctrl+N/O/I`） | 新建工程 / 打开工程 / 导入素材 |
| | `⌘S` / `⌘⇧S` / `⌘E`（`Ctrl+S/Shift+S/E`） | 保存 / 另存为 / 导出视频 |
| | `⌘Z` / `⌘⇧Z`（`Ctrl+Z/Shift+Z`） | 撤销 / 重做 |
| | `⌘K`（`Ctrl+K`） | 打开/关闭 `✦ Magic` AI 面板 |
| | `⌘,`（`Ctrl+,`） | 打开设置 |
| | `?` / `F1` / `⌘/`（`Ctrl+/`） | 打开快捷键帮助窗口 |

---

## LGPL 合规校验与跨平台打包

CollieCut 严格遵循 **MIT 主程序 + LGPL-2.1+ FFmpeg 动态库** 边界（详见 [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)）。

### 运行 LGPL 合规检查

```bash
# macOS / Linux：扫描运行时 Rust 源码，确保无 GPL 编码器候选
./scripts/verify-lgpl.sh --source-only

# 校验已打包的二进制/应用包与 FFmpeg 配置
./scripts/verify-lgpl.sh --binary target/dist/CollieCut.app --ffmpeg "$(which ffmpeg)"
```

```powershell
# Windows：校验运行时源码、FFmpeg -buildconf 及打包目录中的 DLL
.\scripts\verify-lgpl.ps1 -FfmpegExe vendor\ffmpeg-win64-lgpl\bin\ffmpeg.exe -DistDir target\dist\CollieCut-win64-portable
```

### 构建跨平台发行包

```bash
# macOS：构建自包含 CollieCut.app（自动打包 Frameworks、install_name_tool 重写路径并签名）与 .dmg
./scripts/package-macos.sh                 # 生成 target/dist/CollieCut.app 与 CollieCut-macos-arm64.dmg
./scripts/package-macos.sh --no-dmg        # 仅生成 .app 应用包
./scripts/package-macos.sh --strict-lgpl   # 若链接了 libx264/libx265 则直接报错
```

```powershell
# Windows：生成绿色免安装便携 ZIP，并可选调用 Inno Setup 生成安装程序
.\scripts\package-windows.ps1
.\scripts\package-windows.ps1 -BuildInstaller
```

```bash
# Linux：生成含启动脚本、LGPL .so 动态库、图标与 .desktop 菜单项的发行压缩包
./scripts/package-linux.sh
./scripts/package-linux.sh --strict-lgpl
```

---

## 开源协议

- **CollieCut 主程序**：[MIT License](LICENSE) © 2026 CollieCut Contributors
- **随附 FFmpeg 动态库**：LGPL-2.1-or-later（详见 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)）
