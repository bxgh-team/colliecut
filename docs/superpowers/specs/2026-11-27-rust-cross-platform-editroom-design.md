# 跨平台极简 Rust AI 视频剪辑器（`CollieCut`）设计文档

> **状态**：已批准，项目正式定名为 `CollieCut`  
> **参考源码**：`/Users/weiwu/workdir/Editroom`（MIT 开源 macOS 原生版本，保持只读参考）  
> **目标存放**：独立新建的 Rust Cargo Workspace 仓库（`/Users/weiwu/workdir/CollieCut`）

---

## 1. 项目意图与背景（Why）

**起因与痛点**：macOS 开源剪辑器 **Editroom** 展示了极佳的产品方向——体积极轻、界面克制、无需代理直剪 4K，并将多模态素材理解、一键踩点与 AI Agent（MCP）无缝融入真实多轨时间线。但它深度绑定 macOS 独占框架（`SwiftUI`/`AppKit`、`AVFoundation`、`CoreImage`/`Metal`、`VideoToolbox`、`Vision`、`Speech`、`FoundationModels`），且内置 AI 仅限 Claude/ChatGPT 本地 CLI 订阅，大量只有 Windows 电脑（尤其是普通 Intel 集成显卡轻薄本）的用户和习惯使用 **DeepSeek** 等开放 API 的用户无法使用。

**真实意图**：借此机会，用 **Rust** 从零打磨一款像 Editroom 一样**克制、极简、跨平台（Windows 优先，兼顾 macOS 与 Linux）、原生高性能且开源给大众使用**的视频剪辑器。软件面向普通创作者（不要求懂命令行、不要求手动装 FFmpeg 或手写 MCP JSON 配置），原生内置 **DeepSeek V4.1 多模态**（及任意 OpenAI 兼容模型）完成看图选片、对话精剪与自动踩点。

---

## 1.5 竞品与 AI 剪辑生态分析及核心竞争力

在正式动工前，我们横向拆解了市面上主流的 5 类 AI 剪辑方案与 Agent Skills，明确它们的底层技术与我们的差异化定位：

### 市面 5 类竞品与 AI 剪辑 Skills 底层技术拆解

| 类别与代表项目 | 底层技术栈 | 擅长场景 | 核心短板 |
| :--- | :--- | :--- | :--- |
| **1. AI 剪辑 Skills / CLI**<br>（`ffmpeg-skill`、`video-editing-skill`、`nouclip`、`MakeMyClip`、`FireRed-OpenStoryline`） | Coding Agent（Claude Code / Codex）+ Python/Node + `Whisper` + `FFmpeg filter_complex` 命令行 | 口播去停顿/删口癖、批量切片、开发者自动化 | **无可视化实时时间线，纯“开盲盒”批处理**；微调切点成本高；重度依赖文字转写，对无旁白实拍 Vlog/踩点无力；普通用户环境配置门槛极高 |
| **2. 代码即视频框架**<br>（`Remotion + MCP`、`OpenFilm`） | React / HTML+CSS+Canvas `frame(t)` + 无头 Chromium 逐帧渲染 + FFmpeg + Agent Skills | MG 动效、数据可视化、产品宣传片 | 用浏览器引擎渲染 4K 实拍素材太重太慢，**并非为日常实拍剪辑设计** |
| **3. Electron / Web 对话剪辑器**<br>（`OpenChatCut`、`OpenCut` Web） | Electron + React + WebGL2/Remotion/WASM + FFmpeg + Vercel AI SDK + MCP | 跨平台对话式剪辑原型 | Electron 体积与内存偏重，4K 多轨实拍拖动上限受限于浏览器运行时；缺少极简克制美学与确定性音乐踩点分析 |
| **4. 原生 Rust / 传统开源 NLE + MCP**<br>（`Editroom`、`FilmCraft`、`Kdenlive + MCP`） | `Editroom`（Swift/Metal）；`FilmCraft`（纯 Rust 解码 + MF/wgpu/egui）；`Kdenlive`（C++/Qt/MLT） | 本地原生多轨剪辑 | `Editroom` 锁死 macOS 且绑死 Claude/ChatGPT；`FilmCraft` 实测 Windows Intel 核显 4K H.265 明显卡顿且偏向 Premiere 重型界面；`Kdenlive` 门槛高、非 AI 原生 |
| **5. 闭源商业软件**<br>（剪映/CapCut、Descript、OpusClip、Gling、DaVinci Resolve） | 剪映（原生 + 云端微服务）；Descript（云端 ASR + Text DOM）；达芬奇（本地 NPU/GPU） | 大众模板剪辑、播客口播或好莱坞专业后期 | 剪映/Descript 强绑 VIP 订阅付费、云端隐私顾虑且界面日趋臃肿；达芬奇学习曲线陡峭且无自然语言 Agent 剪辑 |

### 我们的产品竞争力（差异化切入点）

在当前 Windows 开源生态里，尚未出现同时占住以下 **4 个交集** 的产品，这正是 `CollieCut` 的核心护城河：

1. **“真原生实时时间线” × “AI 剪辑大脑”无缝合一（降维打击 AI Skills/CLI）**：AI 完成 80% 粗剪与繁琐操作，人在实时 GPU 时间线上丝滑精修最后 20%，告别盲盒式命令行渲染与反复返工。
2. **Windows 核显 4K 流畅 + 30–60 MB 极致轻快（胜过 Electron，绕开纯 Rust 解码器坑）**：以 LGPL FFmpeg 为一等公民——实测同台 Windows Intel 核显机上，**FFmpeg 的 `hevc_qsv` 硬解与纯 `hevc` SIMD 软解均毫无压力**，形成“硬解优先 + 高性能 SIMD 软解兜底”双保险，普通轻薄本开箱即顺。
3. **自带模型自由（BYOK）+ “既懂画面又懂节奏”（补齐 Editroom 与口播 Skill 的盲区）**：打破 macOS 与 Claude/ChatGPT 订阅限制，开箱支持 **DeepSeek V4.1 多模态**与任意 OpenAI 兼容模型（无软件订阅费、本地隐私可控）；结合**多模态接触表看图 + 本地笔记缓存**与**纯 Rust 画质/节拍确定性踩点引擎**，同时覆盖实拍 Vlog、混剪踩点与常规剪辑。
4. **面向普通人的安全感与极简美学**：零命令行安装、Editroom 式极简三段式界面、内置 Magic **草稿隔离 + 一键 `Ctrl+Z` 原子撤回**，让非技术用户填一个 API Key 就能放心交给 AI 剪片。

### 明确不硬拼的战场（战略克制）
- 不与剪映拼“海量网红模板/贴纸/云端素材库”；
- 不与 Remotion / OpenFilm 拼“代码生成 MG 动效宣传片”；
- 不与 DaVinci Resolve 拼“影视级节点调色与复杂 VFX 合成”。

---

## 2. 目标、非目标与反目标

### 2.1 V1 核心目标（采用方案 A：核心剪辑 + AI 闭环优先）

V1 定位为“**朋友能真正拿来日常剪片、开源也有明确差异化卖点的 0.1 可用版本**”，分为 3 个递进阶段，其中 **Phase 0 为强制技术验证闸门**：

1. **Phase 0（媒体底座硬门槛 Spike）**：
   - 在 Windows（重点验证 **Intel 集成显卡**）、macOS、Linux 上跑通 `FFmpeg` 硬解（Windows 实测并择优 `qsv` / `d3d11va`，并已实测确认目标 Intel 核显机器上 FFmpeg `hevc_qsv` 硬解与 `hevc` SIMD 软解均无压力；macOS 走 `VideoToolbox`；Linux 走 `VA-API` / `CUDA`）→ `wgpu` GPU 实时渲染 → 毫秒级拖动 Seek → `cpal` 音频主时钟同步。
   - **硬验收标准（已确认）**：
     - 面向 Windows Intel 核显上的 **4K30/60 4:2:0（8-bit / 10-bit）单轨及双轨交叉溶解**素材（含手机 VFR 可变帧率），无需用户安装微软商店 HEVC 扩展；
     - **允许播放和拖动时动态降采样预览**（如半分辨率 / 1080p），暂停看细节与最终导出保持完整 4K（与 Editroom `previewSize` 思路一致）；
     - 音画同步漂移 < 40 ms，并跑通同源渲染下的 LGPL 硬件/软件导出。
2. **V1 基础非编剪辑器**：
   - **全格式导入**：支持 MP4/MOV/MKV/MXF/WebM/JPG/PNG/MP3/WAV/M4A 等，自动探测流信息与缩略图/波形生成，零代理直剪。
   - **多轨时间线**：无限视频轨（`V1..Vn`）与音频轨（`A1..An`），支持切割（Blade）、头尾裁剪（Trim）、拖拽移动、涟漪删除（Ripple Delete）、关闭间隙、音画分离（Detach Audio）、片段复制、入出点（In/Out）、标记点（Marker）、基础缩放/位移/画面比例裁剪（16:9、9:16、1:1、4:5）。
   - **实时调色与基础文字/转场**：
     - 完整移植 Editroom 内置的 **8 套胶片风格 LUT**（`Warm film`、`Golden hour`、`Film print`、`Teal and orange`、`Pastel`、`Bleach bypass`、`Mono`、`Cool night`）+ 基础曝光/对比度/饱和度滑块；
     - 基础文字标题轨（字号/颜色/位置/淡入淡出）与片段头尾淡入淡出、基础交叉溶解（Cross Dissolve）；
     - 每片段恒定变速（Constant Speed）与轨道静音/独奏/音量调节。
   - **导出（严格 LGPL 策略，已确认）**：
     - 基于 LGPL FFmpeg 的 MP4（H.264 / HEVC，高画质/网络两档预设）与 WAV 音频导出，支持仅导出入出点区间及画幅裁剪（9:16 竖屏等），导出画面与预览保持一致；
     - 编码优先级：优先调用平台硬件编码器（`h264_qsv`/`hevc_qsv`、`h264_mf`/`hevc_mf`、`h264_nvenc`/`hevc_nvenc`、`h264_amf`/`hevc_amf`、`h264_videotoolbox`/`hevc_videotoolbox`）；
     - 软编兜底规则：**H.264 软编回退使用 LGPL/BSD 兼容的 `libopenh264`**；**HEVC 仅支持硬件编码**，若当前机器无可用 HEVC 硬编则给出清晰提示并自动提供回退到 H.264 导出，彻底避免 GPL（`libx264`/`libx265`）协议冲突。
   - **独立工程格式与撤回（已确认）**：
     - 采用**独立、干净、带版本号（`schema_version: 1`）的 JSON 工程格式**（不强求兼容 macOS `.editroom` 工程文件），内部与磁盘均使用无损 64 位整数微秒时间戳，记录相对路径支持整目录迁移；
     - 基于 `Arc<Project>` 不可变快照的无限步 Undo / Redo。
   - **界面语言与字体（已确认）**：
     - V1 原生支持**中英双语（`zh-CN` / `en`）**，从 Phase 1 建立轻量编译期 i18n 字符串表；
     - UI 中文字形与默认视频标题在运行时直接加载操作系统自带字体（Windows 微软雅黑 / macOS 苹方 / Linux Noto Sans CJK），不往安装包塞入十几 MB 字体文件，守住 30–60 MB 轻量体积。
3. **V1 Magic AI（DeepSeek V4.1 多模态）与 MCP 闭环**：
   - **开箱即用模型接入**：应用内设置面板直接填写 API Key、Base URL 与模型名（默认适配 **DeepSeek V4.1 多模态 `deepseek-flash`**，同时兼容 OpenAI、Qwen-VL、Gemini、Ollama 等任意 OpenAI 兼容接口）。
   - **双轨 AI 剪辑**：
     - **多轮多模态 Agent 精剪**：内置 Tool-Calling 循环，移植 Editroom 剪辑师 System Prompt、`@playhead` / `@selected` / `@in-out` / `@素材名` / `@clip` / `@marker` 上下文解析；支持 `look_at_media`（发送带时间戳的九宫格接触表 JPEG 给 DeepSeek V4.1）、`note_media`（将模型生成的 2~3 行画面笔记缓存在本地 SQLite FTS，后续搜索与二次剪辑直接复用省 Token）以及 `get_frame`（回看成品帧自查修正）。
     - **快速确定性踩点粗剪**：移植 Editroom 的纯 Rust `MediaAnalyzer`（亮度/拉普拉斯清晰度/帧间运动抖动/色彩丰富度 + `rustfft` 音乐 BPM/节拍/小节起始检测）与 `AutoPlanner`（支持 DeepSeek 输出轻量 `LocalRecipe` JSON，一键按拍点/小节生成粗剪）。
   - **草稿隔离与原子撤回**：内置 `magic-agent` 的全部工具调用均在独立 `Arc<Project>` 草稿副本上静默执行（支持 AI 自纠错 `history(undo)`），不干扰主时间线；完成后合并为**单次 Undo 步骤**提交到主时间线，用户 `Ctrl+Z` 一键还原。
   - **内置本地 MCP Server**：监听 `127.0.0.1` 暴露精简的 ~20 个 V1 原子剪辑工具（支持 Streamable HTTP 及 `--mcp` stdio 桥接），方便极客用户同时接入 Claude Code、Cursor 等外部 Agent。

### 2.2 明确非目标（放至 V2 及以后）

- 变速曲线（`SpeedRamp` 关键帧缓动变速）与倒放（Reverse）。
- 丰富转场库与复杂特效（V1 仅保留淡入淡出与交叉溶解）。
- 端到端 10-bit HDR 预览与 HLG/PQ HDR 导出（V1 统一在输入端 Tone-mapping 至 SDR Rec.709，见第 5.2 节）。
- 本地端侧语音识别（`whisper-rs` 自动字幕轨与词级精剪）——V2 作为按需下载模型包加入，避免 V1 被数 GB 权重和显卡推理驱动拖垮。
- 本地端侧向量检索（`SigLIP` + `ONNX Runtime` + `sqlite-vec`）——V1 通过 DeepSeek V4.1 看接触表生成画面笔记 + SQLite FTS 覆盖语义搜索，V2 再提供纯离线视觉索引选项。
- 专业三色轮（Shadows/Midtones/Highlights）与自定义外部 `.cube` 文件导入。
- ITU-R BS.1770 LUFS 目标响度自动标准化与人声自动闪避（Ducking）。
- macOS `.editroom` 工程文件导入转换器（V2 可选插件）。
- Editroom 风格的多光标群体动画落轨回放（`MagicShow`）——V1 采用清晰的进度提示 + 原子落轨，V2 视情况补动画。

### 2.3 反目标（出现即视为项目失败）

- **Intel 核显 4K H.265 卡顿**：在主流 Windows Intel 集显机器上播放或拖动 4K H.265（4:2:0）明显掉帧，或逼迫用户去微软商店购买 HEVC 扩展。
- **预览与导出不一致**：预览里调好的 8 套胶片 LUT、9:16 裁切、文字位置或切点，导出的 MP4 颜色/构图/帧对齐跑偏。
- **环境配置门槛高**：需要普通 Windows 用户自行安装 FFmpeg、Python、Node.js、CUDA 或手动编写 JSON 配置文件才能剪辑。
- **AI 污染时间线**：内置 Magic AI 思考过程中不停闪屏改乱时间线，或者一次 AI 剪辑产生几十条零碎历史导致无法一键撤销。
- **界面过度复杂**：做成 Premiere 式十几个浮动面板的传统软件，背离 Editroom 的极简三段式体验。

---

## 3. 硬性约束

| 维度 | 约束要求 |
| :--- | :--- |
| **目标平台** | **Windows 10/11 x64（一等公民，重点保障 Intel 核显，同时支持 NVIDIA / AMD）**；兼顾 macOS（Apple Silicon）与 Linux x64。 |
| **开发语言** | 核心与 UI 全部使用 **Rust**（Cargo Workspace）；仅底层音视频编解码与封装通过 FFI 调用 **FFmpeg（LGPL-2.1+ 动态库随应用分发）**。 |
| **许可证合规** | 主项目采用 **MIT** 开源协议；分发包内的 FFmpeg 严格采用 **LGPL 编译选项（关闭 `--enable-gpl` / `--enable-nonfree`）并以动态库（`.dll`/`.dylib`/`.so`）链接**，H.264 软编兜底使用 `libopenh264`，HEVC 仅硬编，附带对应声明与构建脚本。 |
| **体积与启动** | 主程序目标安装包控制在 ~30–60 MB（含 LGPL FFmpeg 动态库，不内置中文字体包），冷启动 < 1 秒，无 WebView / Electron 内存膨胀。 |
| **代码仓库边界** | 作为独立新仓库开发，不修改当前 `/Users/weiwu/workdir/Editroom` 参考仓库中的 Swift 源码。 |

---

## 4. 方案对比与最终选型（Approaches）

在敲定最终路线前，我们评估并实测了 4 种方案：

| 方案 | 核心思路 | 权衡与实测结论 | 结果 |
| :--- | :--- | :--- | :--- |
| **1. 直接移植 Editroom Swift 代码** | 在现有 Swift 仓库上做 Windows 条件编译 | Editroom 的 UI、4K 合成、硬解、视觉与语音均强绑定 Apple 独占框架，Windows 上不存在对应 API，无法直接移植。 | **淘汰** |
| **2. 基于 Electron / TypeScript 开源项目（如 OpenChatCut）二开** | 复用已有 Windows 安装包和 DeepSeek 支持，再移植 Editroom 算法 | 上手快，但不符合开发者用 Rust 打造轻量原生跨平台剪辑器的初心，且受限于 Web/Electron 内存与渲染上限。 | **淘汰** |
| **3. 复用纯 Rust 开源 NLE 引擎（`OpenCut` / `FilmCraft` L0–L4）** | `OpenCut` 走 GPUI 桌面端，或引入 `FilmCraft` 无头引擎 crate 自写极简 UI | ① `OpenCut` Rust 桌面端尚处极早期 WIP；② **Windows Intel 核显实测 `FilmCraft`**：4K H.264 正常，但 **4K H.265 明显卡顿**（Media Foundation 缺 HEVC MFT 后回退纯 Rust 软解），而同机 `ffplay -vcodec hevc_qsv` 流畅；且实测同系项目（如 SoundCraft 等）后发现宣传与实际稳定度落差较大，绑定第三方 Alpha 引擎风险过高。 | **淘汰** |
| **4. 自研克制纯 Rust 引擎（`FFmpeg` + `wgpu` + `cpal` + `egui`）** | 保持 Editroom 的克制体量，FFmpeg 负责全格式硬解/导出，`wgpu` 负责 GPU 合成调色，`cpal` 负责音频主时钟，`egui` 负责极简 UI，纯 Rust 吸收 Editroom AI 与分析精髓 | **前期媒体底座研发成本最高**（需攻克 VFR、Seek 缓存、音画同步与 Windows 打包），但**格式兼容与 Intel 核显 H.265 性能一步到位、架构完全自主可控、无上游 Alpha 隐患**。通过设立强制 Phase 0 Spike 闸门来前置化解底座风险。 | **已选定** |

---

## 5. 架构与已敲定的技术设计

### 5.1 Cargo Workspace 分层结构 `[架构师代定]`

```text
CollieCut/
├── crates/
│   ├── project-model/    # 纯数据模型：schema_version=1、整数微秒时间轴、Arc<Project> CoW 快照、Clip/Track/LUT/Marker、JSON 读写与相对路径解析
│   ├── media-engine/     # FFmpeg 解码/硬解池（QSV/D3D11VA/VideoToolbox/VA-API）、VFR PTS 映射、帧缓存、波形/缩略图提取、LGPL MP4/WAV 导出
│   ├── gpu-compositor/   # wgpu 管线：NV12/P010 -> SDR Rec.709（含 HLG/PQ Tone-mapping）、3D LUT 8 套胶片调色、缩放裁剪、溶解转场、系统字体文字层合成
│   ├── audio-engine/     # cpal 实时多轨混音流、音频主时钟（驱动视频播放进度）、淡入淡出包络与静音/独奏热切换
│   ├── media-analyzer/   # 移植 Editroom MediaAnalyzer：画质打分（亮度/拉普拉斯清晰度/抖动/色彩）、rustfft BPM/节拍/小节检测、九宫格 ContactSheet 生成
│   ├── auto-planner/     # 移植 Editroom AutoPlanner + LocalRecipe：按时间/画质/节拍确定性自动粗剪
│   ├── magic-agent/      # DeepSeek V4.1 多模态 + OpenAI 兼容 Tool-Calling 循环、Editroom 剪辑师 Prompt、@上下文解析、SQLite FTS 画面笔记缓存、Draft 隔离与原子提交
│   ├── mcp-server/       # 内置本地 127.0.0.1 Streamable HTTP MCP Server + `--mcp` stdio 桥接
│   └── app-egui/         # 极简三段式 egui 双语桌面客户端（素材库 + wgpu 预览窗 + 磁性多轨时间线 + 折叠检查器 + Magic 弹窗 + 设置）
```

### 5.2 关键技术决策说明

1. **色彩管线：V1 统一为 SDR Rec.709 工作与导出空间 `[架构师代定]`**：
   - 与原版 Editroom（[SourceColor.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Engine/SourceColor.swift) + [TimelineCompositor.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Engine/TimelineCompositor.swift)）保持一致：输入端遇到 10-bit `P010` HLG / PQ（如 iPhone HDR、安卓 HDR10）或相机 Log 素材时，先在 `gpu-compositor` 的 WGSL 输入着色器中自动完成 **BT.2020 HLG/PQ → SDR Rec.709 色调映射（Tone-mapping）**，后续统一在 SDR Rec.709 空间叠加 8 套胶片 3D LUT（33×33×33 纹理）、裁切与文字，并导出标准 8-bit Rec.709 MP4。
   - 理由：彻底避免手机 10-bit HDR 素材导入后发灰/过曝，让 Editroom 的 8 套 Rec.709 胶片公式原汁原味生效，同时避开 V1 跨平台 HDR Swapchain 的高复杂度。
2. **预览与导出“同源渲染”原则 `[架构师代定]`**：
   - `gpu-compositor` 同时支持窗口 `Surface`（实时预览，按当前播放状态动态切换 1080p/半分辨率或暂停时全 4K）和离屏全分辨率 `Texture` 回读（送入 FFmpeg 编码导出），确保 LUT、缩放裁切、淡入淡出和文字层在预览与成片中一致。
3. **Windows Intel 核显 4K H.265 流畅策略（已结合 `hevc_qsv` 实测确认）**：
   - Phase 0 在 Windows Intel 核显上并列基准测试 **`qsv`（`hevc_qsv` / `h264_qsv`）与 `d3d11va`** 两条硬解路径，按吞吐与向 `wgpu` 传帧的综合延迟自动择优；非 Intel 显卡走 `d3d11va` / `nvdec`；macOS 走 `videotoolbox`；Linux 走 `vaapi` / `cuda`；全失败时平滑回退 FFmpeg 多线程 SIMD 软解。
   - 硬解帧保持 `NV12` / `P010` 直入 `wgpu` 在 WGSL 中完成 YUV→RGB 与色调映射，避免 CPU 端 4K RGBA 色彩转换瓶颈。
   - **拖动流畅（Scrubbing）**：参考 Editroom [ScrubCache.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Engine/ScrubCache.swift)，为视频素材后台异步生成低分辨率帧带缓存（Scrub Strip），快速拖动时秒出缓存帧，停手后瞬间换上全分辨率精确帧。
4. **DeepSeek V4.1 接口协议适配与纯文本模型降级策略 `[架构师代定]`**：
   - Phase 2 启动第一天必须先做一次最小 HTTP 协议探测（API Contract Probe），实测当前 `deepseek-flash` 对“工具调用结果带图”的具体协议要求（是否直接支持 `role: "tool"` 内嵌 `image_url`，或需按规范在紧随其后的合成 `role: "user"` 消息中注入接触表图片；以及是否需在多轮工具调用间原样回传 `reasoning_content`），`magic-agent` 内置可配置适配器兼容上述两种协议形态。
   - V1 以“单一多模态 Tool-Calling 模型”（如 `deepseek-flash`、GPT-4o、Gemini、Qwen-VL-Max）为默认配置，不引入双模型路由复杂度；若用户配置了纯文本 OpenAI 兼容模型，`magic-agent` 自动降级（关闭 `look_at_media` / `get_frame` 的图片发送，改为依赖 `MediaAnalyzer` 指标与已有画面笔记）。
5. **外部 MCP 客户端语义 vs 内置 Magic 草稿语义 `[架构师代定]`**：
   - 沿用 macOS Editroom（[MCPServer.swift](file:///Users/weiwu/workdir/Editroom/Editroom/MCP/MCPServer.swift)）经过验证的区分策略：
     - **内置 `magic-agent`**：始终通过内部隔离草稿（`Arc<Project>` 副本，类似 `?draft=<token>`）静默执行全部步骤，完成后合并为**单次原子 Undo** 落轨，严格守住“不污染主时间线、一键撤销”的反目标。
     - **外部 MCP 客户端（Claude Code、Cursor 等）**：默认直接操作实时时间线（每次工具调用记 1 步 Undo，用户可实时看到外部 Agent 的编辑过程）；同时提供可选的 `?draft=<token>` 或 `begin_draft` / `commit_draft` 显式草稿会话供批量任务使用。
6. **时间精度与数据模型**：
   - 内部与 JSON 磁盘持久化统一采用 **64 位整数微秒（`i64` microseconds）**，杜绝 `f64` 累积漂移；对外 MCP 参数与 UI 显示转换为秒/帧码。
   - V1 采用独立精简的 ~20 个原子 MCP 工具（覆盖项目读取、素材列表/搜索/分析/看图/记笔记/取成品帧、增删剪移/分离音画/恒定变速/缩放/基础调色与 LUT/文字/淡入淡出/交叉溶解/标记与入出点/历史撤回/导出）。
7. **Editroom 精髓模块对照移植清单**：

| Editroom 原模块 | 移植目标 Crate | 吸收的核心逻辑 |
| :--- | :--- | :--- |
| [Project.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Model/Project.swift) | `project-model` | Track/Clip/MediaAsset 领域逻辑、相对路径自愈、重叠消解（`resolveOverlaps`）、帧吸附（`snapFrame`） |
| [ColorGrade.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Model/ColorGrade.swift) | `gpu-compositor` | `GradeRecipe`、`LookMath` 8 套内置胶片公式与 3D LUT 烘焙 |
| [MediaAnalyzer.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Magic/MediaAnalyzer.swift) | `media-analyzer` | 拉普拉斯清晰度、帧间运动量、Hasler-Süsstrunk 色彩度、FFT 频谱通量 + 自相关 BPM/拍点/小节检测 |
| [ContactSheet.swift](file:///Users/weiwu/workdir/Editroom/Editroom/MCP/ContactSheet.swift) & [MediaNotes.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Magic/MediaNotes.swift) | `media-analyzer` + `magic-agent` | 带时间戳的 1~12 格 JPEG 接触表拼接；按“路径+大小+修改时间”哈希缓存画面笔记至 SQLite FTS |
| [AutoPlanner.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Magic/AutoPlanner.swift) & [LocalBrain.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Magic/LocalBrain.swift) | `auto-planner` | 按拍摄时间排序、轮询选高分窗口、严格卡音乐节拍/小节切镜头 + `LocalRecipe` 轻量 JSON 配方 |
| [MCPDraft.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Magic/MCPDraft.swift)、[MCPTools.swift](file:///Users/weiwu/workdir/Editroom/Editroom/MCP/MCPTools.swift)、[MagicAgent.swift](file:///Users/weiwu/workdir/Editroom/Editroom/Magic/MagicAgent.swift) | `magic-agent` + `mcp-server` | 隔离草稿与单步提交、V1 核心 ~20 个原子剪辑工具、剪辑师 SOP System Prompt、`@playhead`/`@selected`/`@clip` 指针解析 |

8. **极简三段式 UI 布局（对标 Editroom [design/](file:///Users/weiwu/workdir/Editroom/design)）**：
   - 顶栏：工程名、画幅/帧率状态、**Magic 入口按钮**、导出按钮、语言与设置齿轮。
   - 上半区：左侧**素材库**（支持按文件名与 AI 画面笔记搜索、拖拽入轨）+ 中央 **wgpu 实时预览窗**（播控/时间码/入出点）+ 右侧**可折叠极简检查器**（仅在选中片段时按需展示：胶片 Look/基础调色、缩放位移、音量/淡入淡出、文字样式）。
   - 下半区：全宽**磁性多轨时间线**（视频缩略图条、音频波形、播放头、缩放滑块、Blade/Select 工具切换）。

---

## 6. 交付里程碑（Phased Delivery）

- **Phase 0（媒体底座 Spike，独立可运行 demo，1~2 周）**：最小 `egui + wgpu + FFmpeg + cpal` 窗口，在 Windows Intel 核显机上并列验证 `qsv` / `d3d11va` 硬解播放 4K H.264 与 4K H.265（8/10-bit 4:2:0，含 HLG/PQ→Rec.709 映射）、动态降采样预览与拖动 Seek、音画同步（< 40 ms）及 LGPL 硬编/`libopenh264` 导出。**未通过验收不进入 Phase 1。**
- **Phase 1（极简手动剪辑器，3~5 周）**：落地 `project-model`（`schema_version=1`）、`gpu-compositor`（含 8 套 LUT 与系统字体基础文字/淡入淡出/溶解）、完整多轨时间线交互、中英双语界面、撤回重做、工程读写与 MP4/WAV 导出。
- **Phase 2（DeepSeek V4.1 Magic 与纯 Rust 踩点，3~4 周）**：先完成 1 天 DeepSeek V4.1 多模态 Tool-Calling 协议实测，随后落地 `media-analyzer`、`auto-planner`、`magic-agent`（多模态循环 + 接触表 + SQLite FTS 笔记缓存 + 草稿隔离）与内置 `mcp-server`。
- **Phase 3（打磨与跨平台打包发布，2~3 周）**：对照 Editroom 原版视觉精修 `egui` 样式与快捷键，制作 Windows 安装包/绿色版（内嵌 LGPL FFmpeg DLL）与 macOS/Linux 发布构建。

---

## 7. 留给实施计划与开发者的决策空间

以下技术细节明确交由后续计划与实现阶段自行决定，不在此文档锁死：
- FFmpeg Rust 绑定具体选型（`ffmpeg-next` / `rsmpeg` / 自写薄 `ffmpeg-sys-next` 绑定）以及 Windows CI 自动构建/拉取 LGPL FFmpeg 动态库的脚本方式。
- 帧缓存容量上限、预读窗口大小、后台解码线程池模型与硬件帧回读（Staging Buffer vs. D3D11/wgpu 纹理互操作）的具体优化顺序。
- 运行时系统字体发现与排版库选型（如 `fontdb` + `cosmic-text` / `ab_glyph`）。
- MCP 本地 HTTP 服务具体使用的 Rust crate（如 `axum`、`hyper` 或 `tiny_http`）与 SQLite 封装库（如 `rusqlite` / `sqlx`）。
- 内部错误类型、日志框架（`tracing`）、黄金帧回归测试与 CI 流水线细节。
- 最终公开品牌名（当前文档暂用代号 `CollieCut`）。
