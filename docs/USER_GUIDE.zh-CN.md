# CollieCut v2.0 完整使用手册

> 跨平台极简 Rust AI 视频剪辑器（macOS / Windows / Linux）· MIT 协议 + 严格 LGPL-2.1+ FFmpeg  
> 其他文档：[English User Guide](USER_GUIDE.md) · [AI Agent 接入与 57 工具 MCP 手册](AI_AGENT_GUIDE.zh-CN.md)

---

## 1. 安装与首次启动

### macOS（Apple Silicon `arm64`）
1. 双击打开 `CollieCut-macos-arm64.dmg`，将 `CollieCut.app` 拖入「应用程序（Applications）」。
2. 首次打开若遇到 macOS 提示“无法验证开发者”，前往 **系统设置 → 隐私与安全性 → 仍要打开**，或在终端执行：
   ```bash
   xattr -cr /Applications/CollieCut.app
   open /Applications/CollieCut.app
   ```
3. 应用自包含全部严格 LGPL FFmpeg 动态库，无需额外安装 Homebrew 或系统依赖。

### Windows（x64）
- **安装版**：双击 `CollieCut-Setup-x64.exe`，支持中文/英文安装向导，默认用户级目录安装（无需管理员 UAC），自动创建桌面/开始菜单快捷方式与 `.ccut.json` 工程关联。
- **便携版**：解压 `CollieCut-win64-portable.zip` 后直接双击 `colliecut.exe` 即可运行（零 VC++ Redistributable 额外依赖）。
- 首次运行若 SmartScreen 弹窗提示，点击 **更多信息 → 仍要运行** 即可。

---

## 2. 界面分区总览

- **顶部工具栏**：新建 / 打开 / 保存工程、撤销/重做、画幅切换（`16:9 1080p` / `16:9 4K` / `9:16 竖屏` / `1:1 方形` / `4:5 肖像`）、中/英文切换、`✦ Magic` AI 抽屉、设置、快捷键帮助、`导出`。
- **左侧媒体库（Media Bin）**：导入本地素材、生成 **720p 代理**、一键创建 **`Aa 文字`** / **`■ 纯色`** / **`♪ 配音 (TTS)`**、关键词搜索（支持文件名 + 视觉标签/手动备注 + 语音字幕全文搜索）、`/` 粘贴本地路径或 `http(s)://` 网络地址下载、素材文件夹分类、卡片悬停原片预览。
- **中央监视器（Monitor）**：实时 Metal / DirectX 12 / Vulkan GPU 合成预览、播放控制（J/K/L 变速、逐帧步进、出入点 I/O、标记 M）、缩放精度模式（Auto/Half/Full）、右侧实时**立体声 L/R VU 电平表**与性能遥测 HUD。
- **右侧检视器（Inspector）**：选中任意片段自动展开，涵盖播放速度/变速曲线/倒放/定格、音频响度标准化/BGM 自动闪避、变换/缩放动效/不透明度/6 通道贝塞尔关键帧、调色/Camera Log 还原/自定义 `.cube` 3D LUT、创意特效（旋转/暗角/胶片颗粒/圆角画中画/绿幕抠像）、转场（叠化/甩镜模糊/缩放模糊）及字幕全流程控制。
- **底部磁性时间线（Timeline）**：多轨视频（V1..Vn）与音频（A1..An）、工具切换（选择 `V` / 剃刀 `B`）、磁性吸附、波纹删除、音画分离、字幕轨开关、**`♪ 节拍打点`**、标记编辑、缩放适配、轨道静音/独奏/锁定/隐藏/增益与空轨删除。

---

## 3. 素材管理：导入、URL 下载、代理与备注

1. **导入本地媒体**：点击媒体库右上角 **`+ 导入`**，或直接将视频/音频/图片文件或整个文件夹拖入窗口。
2. **从 URL 下载网络媒体**：点击搜索框右侧的 **`/`** 按钮展开路径栏，粘贴 `http://` 或 `https://` 媒体链接后按回车，CollieCut 会在后台下载并自动导入媒体库。
3. **4K 流畅剪辑代理（720p Proxy）**：点击媒体库右上角 **`720p 代理`**，后台自动为高分辨率视频生成 720p 轻量代理，就绪后素材卡片会显示绿色 **`代理`** 徽标（预览丝滑流畅，最终导出仍使用原片画质）。
4. **文件夹分类**：点击 `+ 文件夹` 创建自定义素材夹，点击卡片右键菜单或拖拽分类，支持快速筛选。
5. **手动编辑素材备注**：点击素材卡片上的 **`✎`** 按钮，输入自定义场景备注或关键词并回车保存；备注持久化在本地 SQLite FTS5 数据库中，可在搜索栏直接检索，并可被 AI Agent 读取理解画面内容。

---

## 4. 内置文字转语音（TTS 配音）

1. 在左侧媒体库快捷栏点击 **`♪ 配音`**，打开「文字转语音（TTS 配音）」弹窗。
2. 输入中文、英文或中英混排旁白文案。
3. 选择引擎与音色：
   - **本地免费离线**：零配置、零费用。macOS 自动调用系统音色（婷婷、美佳、善怡、Samantha 等，默认 `Auto` 按文案自动匹配中/英）；Windows 自动调用系统 `System.Speech`；Linux 支持 `espeak-ng` / `espeak`。
   - **云端 AI（OpenAI 兼容）**：复用「设置」里的 Base URL 与 API Key，通过 `POST /audio/speech` 支持 OpenAI TTS（`tts-1` / `gpt-4o-mini-tts`）、CosyVoice、FishAudio、SiliconFlow 或本地 Edge-TTS 兼容网关。
4. 调节语速（`0.5×` – `2.0×`），点击 **`▶ 试听`** 实时试听。
5. 勾选 **`自动生成卡拉 OK 字幕`** 与 **`自动压低背景音乐 (-9 dB)`**，点击 **`生成并插入播放头`** —— 一次原子操作即可完成 48kHz WAV 合成、自动寻空闲音轨入轨、按人声包络自动切词生成动态字幕并闪避 BGM。

---

## 5. 语音转文字（ASR）、字幕纠错与 SRT/ASS 导出

选中任意带人声的视频或音频片段，在右侧检视器最下方的「动态字幕」区：
- **一键语音识别**：点击 **`识别字幕`**，自动优先加载同目录 `.srt`/`.transcript.json` 或本地缓存，否则调用本机 `whisper-cli` / macOS `whisperkit-cli` 转写并开启卡拉 OK 字幕。若尚未下载 Whisper 模型，可点击 **`下载 Whisper 模型`** 一键拉取 GGML Base 模型。
- **导入外部 SRT**：点击 **`导入 SRT`** 选择本地 `.srt` 字幕文件，自动绑定到当前素材并支持时间线任意裁剪联动。
- **字幕样式微调**：调节字号、纵向安全区位置（Y）、逐词卡拉 OK 高亮与深色描边开关。
- **字幕错别字纠错（CaptionFix）**：在 **`字幕纠错`** 下拉栏选中识别有误的词，输入正确文字（留空即删除该词）并点 **`应用`**，不破坏前后时间轴同步。
- **导出字幕文件**：点击 **`导出 SRT`**（通用纯文本字幕）或 **`导出 ASS`**（完整保留字体大小、安全区边距与卡拉 OK 高亮样式）。

---

## 6. 剪辑、调色、特效、关键帧与音频精修

### 6.1 变速、倒放与定格
- 检视器「播放」区支持常规倍速滑块、**英雄慢动作曲线（Speed Ramp）**、**倒放（Reverse）** 与 **播放头定格（Freeze Frame 2s）**。

### 6.2 6 通道贝塞尔关键帧动画
- 检视器「变换」区提供缩放、X/Y 位移、**不透明度（Opacity）**、自动推拉镜（Zoom In / Out / In-Out），并配有缓动曲线选择器（`Linear` / `Hold` / `EaseIn` / `EaseOut` / `EaseInOut` / `Bezier`）。
- 移动播放头并点击 **`◆ 关键帧`**，一次性记录缩放、位移、旋转、不透明度与音量包络 6 条通道；时间线片段底部会实时绘制金色 **`◆`** 关键帧菱形标记。

### 6.3 电影级调色、Log 还原与绿幕抠像
- 内置 8 款 3D 胶片 LUT（`Film print`、`Warm film`、`Golden hour`、`Teal and orange`、`Pastel`、`Bleach bypass`、`Mono`、`Cool night`）。
- 支持 **Camera Log 还原**（Apple Log / Sony S-Log3 / DJI D-Log M）和加载任意本地 **`.cube` 3D LUT** 文件并调节混合强度。
- 创意特效区提供旋转、暗角、胶片颗粒、圆角画中画、**绿幕/蓝幕色度抠像**，以及 **60fps GPU 区域去水印（Delogo）**：支持「智能边界修补（Coons-patch）」、「柔和模糊」、「马赛克」与四角快捷定位，视频和图片通用，并支持点击 **`+ 导入插件 (.json)`** 扩展本地 AI（IOPaint/LaMa）或云端（阿里云视觉智能）去水印引擎。
- 语音配音弹窗（`配音`）内置 **6 款顶流开源 TTS 插件**（支持自然语言**情绪/语气指令**控制）：
  - ★ **Qwen3-TTS 1.7B（Apache 2.0 · 本地 GPU 顶配）**：Apple Silicon MLX 原生运行，9 款精品人声（`Uncle_Fu`/`Dylan`/`Eric`/`Vivian`/`Serena`/`Ryan` 等）+ 一键「磁性广告 / 温暖纪录片 / 活力解说 / 温柔故事」语气指令；
  - ★ **Kokoro-82M（Apache 2.0 · 本地极速）**：仅 82M 参数秒级出声；
  - ★ **CosyVoice 2/3（阿里开源本地服务）**、**IndexTTS2（B 站影视配音控时服务）**、**Fish Speech 1.5（百万小时拟真叙事）**、**Chatterbox Turbo（MIT 表现力语音）**；
  - 同时内置 **Edge 免费神经语音**、**阿里云百炼 CosyVoice 云端**、**OpenAI 兼容接口**与**系统离线语音**，并支持点击 **`+ 导入插件 (.json)`** 继续扩展。
- 转场区支持**叠化（Dissolve）**、**甩镜模糊（Whip Pan）**、**缩放模糊（Zoom Blur）**。

### 6.4 专业音频与 BPM 节拍打点
- 检视器「音频」区提供 **`-14 LUFS 响度标准化`** 与 **`人声自动闪避 BGM`**。
- 时间线工具栏点击 **`♪ 节拍打点`**，自动分析当前音轨 BPM 并在时间线上生成紫色节拍标记，方便手动踩点剪辑。
- 双击时间线标尺上的任意标记点可**重命名或切换 6 种颜色**，工具栏可一键 **`清空标记`**；空轨道右侧提供 **`×`** 一键删除。

---

## 7. Magic AI、口播去静音、多画幅重构图与多 Agent 协同

点击顶部 **`✦ Magic`** 打开 AI 剪辑面板：
- **快捷智能工具栏**：
  - **画幅选择（`9:16` / `1:1` / `4:5` / `16:9`）+ `智能重构图`**：自动识别画面运动主体并生成平滑追踪关键帧。
  - **`✂ 口播去静音`**：纯本地 VAD 检测静音与中英文语气词（“嗯/呃/那个/um/uh”），一键切除并保持音画与字幕锁死。
  - **`AI 视觉自检精修`**：GPU 离屏抽帧自检黑屏、曝光、标题溢出、字幕安全区与响度，自动修复并给出 0–100 评分。
  - **`✦ 多 Agent 协同`**：按序调度 **Director（粗剪/重构图）→ Colorist（调色）→ Captionist（字幕水合/安全区）→ Mixer（-14 LUFS + 闪避）→ Critic（视觉自检精修）** 5 位专精角色协同成片。
- **AI Agent 模式**：配置 DeepSeek V4.1 / OpenAI / Qwen-VL / Gemini / Ollama 后，支持 `@playhead`、`@selected`、`@素材名` 自然语言指令，并在提交前以 60fps 多光标动画呈现改动，支持 1 键撤销。
- **极速卡点模式（Fast Beat-Cut）**：完全离线零 API Key，一键将多段视频按音乐节拍自动剪辑成片。

---

## 8. 导出、NLE 工程交换与无头命令行批处理

### 图形界面导出
点击顶部 **`导出`**：
- 支持 **MP4 (H.264)**、**MP4 (HEVC 硬件编码)**、**纯音频 WAV (48kHz PCM)**，可选「仅导出出入点区间」。
- 支持一键导出 **Final Cut Pro / DaVinci Resolve FCPXML v1.10** 与 **Premiere / Avid CMX 3600 EDL** 工程文件。

### 无头命令行（Headless Batch CLI）
适合自动化流水线、批量生成短视频与 CI 渲染（不弹出 GUI 窗口）：
```bash
colliecut \
  --auto-cut /path/to/media_folder \
  --prompt "电影感 竖屏 加字幕" \
  --studio \
  --reframe 9:16 \
  --critique-fix \
  --codec h264 --quality high \
  --render /path/to/output_9x16.mp4 \
  --fcpxml /path/to/output.fcpxml \
  --edl /path/to/output.edl \
  --save-out /path/to/project.ccut.json
```

---

## 9. 常用快捷键速查

| 快捷键 | 功能 |
| :--- | :--- |
| `Space` / `K` | 播放 / 暂停 |
| `J` / `L` | 倒放 / 快进穿梭 |
| `←` / `→` | 逐帧微调（`Shift` 跳 10 帧） |
| `↑` / `↓` | 跳至上/下一个剪辑点 |
| `V` / `B` | 切换选择工具 / 剃刀工具 |
| `Cmd/Ctrl + K` | 在播放头分割选中片段 |
| `Delete` / `Shift + Delete` | 删除 / 波纹删除 |
| `Cmd/Ctrl + D` | 复制选中片段 |
| `I` / `O` / `Alt + X` | 设置入点 / 出点 / 清除出入点 |
| `M` | 在播放头添加标记（双击标记可改名换色） |
| `Cmd/Ctrl + Z` / `Cmd/Ctrl + Shift + Z` | 撤销 / 重做 |
| `Cmd/Ctrl + S` / `Cmd/Ctrl + E` | 保存工程 / 打开导出弹窗 |
| `?` | 打开内置快捷键帮助面板 |
