# CollieCut AI Agent 接入与 74 工具 MCP 操作手册

> **给 AI Agent（Claude Code / Cursor / Codex / Antigravity / 自定义 Agent）的权威接口、4 大场景 Skills、声明式 `storyboard.json` 编译器、74 个 MCP 工具全目录与逐帧审片返工工作流指南**  
> English version: [AI_AGENT_GUIDE.md](AI_AGENT_GUIDE.md) · 用户手册：[USER_GUIDE.zh-CN.md](USER_GUIDE.zh-CN.md) · 分镜 Schema：[schemas/storyboard.schema.json](../schemas/storyboard.schema.json) · 分镜示例：[examples/declarative_promo.storyboard.json](../examples/declarative_promo.storyboard.json)

---

## 0. 一键初始化 Agent 环境（推荐）

```bash
colliecut --doctor               # 输出 JSON 环境诊断（GPU、ASR、MLX、插件、Skills）
colliecut --install-skills       # 一键安装官方剪辑 Skills 到 ~/.agents/skills 与 ~/.claude/skills
colliecut --install-mcp all      # 一键注册 MCP 到 Claude Code / Cursor / Codex / Antigravity
colliecut --setup-tts qwen3      # （可选）一键配置 Apple Silicon 本地 Qwen3-TTS 1.7B MLX 运行时
```

---

## 1. 接入方式（两种传输协议，开箱即用）

CollieCut 启动后默认在本机回环地址开启 **MCP Streamable HTTP Server**（可在「设置 → MCP」中一键复制配置片段）：

- **默认端点**：`http://127.0.0.1:17865/mcp`（仅绑定 `127.0.0.1`，不对外网暴露）
- **协议规范**：MCP JSON-RPC 2.0（`initialize` / `tools/list` / `tools/call`）

### 方式 A：Streamable HTTP 直连（推荐，低延迟且支持实时多光标）

#### Claude Code
```bash
claude mcp add --transport http colliecut http://127.0.0.1:17865/mcp
```

#### Cursor / Windsurf / Antigravity（`mcp.json`）
```json
{
  "mcpServers": {
    "colliecut": {
      "url": "http://127.0.0.1:17865/mcp"
    }
  }
}
```

#### OpenAI Codex CLI（`~/.codex/config.toml`）
```toml
[mcp_servers.colliecut]
url = "http://127.0.0.1:17865/mcp"
```

### 方式 B：Stdio 桥接模式（`--mcp`，兼容仅支持 Stdio 的客户端或无头工程）
- 若 CollieCut 桌面端正在运行，自动桥接到实时的 `http://127.0.0.1:17865/mcp`；
- 若未启动桌面端，可直接指定 `--project` 离线打开工程执行全部 74 个工具并保存：
```json
{
  "mcpServers": {
    "colliecut": {
      "command": "/Applications/CollieCut.app/Contents/MacOS/colliecut",
      "args": ["--mcp", "--project", "/path/to/project.ccut.json"]
    }
  }
}
```
> Windows 路径示例：`C:\\Users\\<User>\\AppData\\Local\\Programs\\CollieCut\\colliecut.exe`

---

## 2. AI Agent 黄金操作协议（必读）

### 2.1 隔离草稿会话（Draft Session）—— 保证 1 步原子撤销
多步复杂剪辑**强烈建议使用 Draft 会话**，这样所有中间试错不会污染用户的实时时间线，提交时合并为 **1 个原子 Undo 步**：
1. 调用 `begin_draft` → 获得 `draft_token`（如 `draft_a1b2c3`）。
2. 将后续 HTTP 请求发往 `http://127.0.0.1:17865/mcp?draft=draft_a1b2c3`。
3. 用 `get_frame` / `visual_critique` 确认成片视觉效果满意后，调用 `commit_draft`（`label: "你的编辑摘要"`）一次性提交；若放弃则调用 `discard_draft`。

### 2.2 实时多光标协作（`AgentPresence`）
在 MCP `initialize` 握手中声明 `clientInfo.name`（例如 `"claude-code"`、`"cursor"`、`"codex"`、`"antigravity"`），CollieCut 桌面端会在时间线/媒体库/监视器上实时渲染对应品牌色的光标气泡，让用户直观看到 Agent 正在操作的片段与时间戳。

### 2.3 视觉闭环与逐帧审片批注返工（Visual Critique + Review Pins）
不要“盲剪”！
- 每次排版、重构图、加标题或调色后，调用 `get_frame` 与 `visual_critique`（`auto_fix: true`）进行实渲帧质检。
- 当用户在左侧边栏 **「审片 (Review)」** 面板（快捷键 `Shift+M` 或监视器 `📌` 按钮）留下逐帧修改意见时，调用 **`get_review_pins(include_resolved=false, render_snapshots=true)`** 一次性获取按时间排序的 SMPTE 时间码、精确帧号、重叠片段 `active_clips` 以及实渲帧快照路径，随后用 `patch_clip` 定点修复。

### 2.4 4 面全同步能力（Inspector / Storyboard / Surgical Patch / MCP）
- **GPU 混合模式（`blend_mode`）**：`normal`、`multiply`、`screen`、`add` —— 在右侧检视器、`storyboard.json`（shots / overlays / title / `title_cards` / `brand_frame` / `subtitles`）、`patch_clip` 与 `set_effects` 四面完全一致。
- **纯 Rust 语音清理与 3 段均衡（`audio_enhance`）**：支持直接传预设字符串（`off` / `clear_voice` / `warm_podcast` / `background_music`）或传对象 `{ enabled?, preset?, highpass_hz?, noise_gate_db?, low_db?, mid_db?, high_db? }`（含高通滤波 `20–400 Hz`、平滑 RMS 噪声门 `-60..-20 dBFS` 与低/中/高三段 `±12 dB` EQ）。
- **纯 Rust WSOLA 变速保音高（`preserve_pitch`）**：默认 `true`，恒定倍速（`0.25×..4.0×`）在实时预览与导出中均保持原声自然音高；设为 `false` 可恢复传统变调变速。

---

## 3. 全部 74 个 MCP 工具分类速查

### A. 工程检查、逐帧审片、插件发现与视觉理解（10 个 · 只读为主）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `get_project` | — | 获取完整工程状态（画幅、帧率、轨道、所有片段的 `preserve_pitch`/`audio_enhance`/`effects.blend_mode`/调色/转场/字幕/标记/出入点） |
| `list_media` | — | 列出媒体库所有素材及其元数据与持久化 SQLite 视觉备注 |
| `search_media` | `query`, `limit?` | 全文检索文件名 + SQLite FTS5 视觉备注 + 语音字幕 |
| `analyze_media` | `asset_id`, `moment_length?` | 分析音频 BPM 节拍点或视频高能运动/构图评分 |
| `look_at_media` | `asset_id`, `frames?`, `times?`, `grid?` | 提取素材多帧拼图 JPEG（传 `grid: true` 叠加 `0.1` 步长归一化 UV 网格便于精确定位去水印与标题） |
| `note_media` | `asset_id`, `notes` | 写入/更新素材持久化视觉备注（SQLite FTS5） |
| `get_frame` | `time?` | 在时间线 `time` 秒处真实 GPU 离屏渲染一帧 JPEG |
| `list_looks` | — | 列出全部 8 款内置 3D 胶片 LUT 名称与描述 |
| `list_plugins` | `category?` (`tts`/`delogo`/`media_search`/`audio_separate`/`motion_render`/`publish`) | 列出所有内置及用户导入的插件、可用状态、音色表与插件目录 |
| `get_review_pins` | `include_resolved?`, `render_snapshots?` | 返回按时间排序的逐帧审片批注（含 SMPTE `timecode`、`frame_index`、`resolved`、`active_clips` 与可选实渲帧 `snapshot_path`） |

### B. 素材入库、代理与基础剪辑（14 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `import_media` | `paths[]`, `folder?` | 导入本地文件或文件夹，可选直接归类到指定素材夹 |
| `download_media` | `url`, `filename?`, `folder?`, `output_dir?` | 从 HTTP/HTTPS 或 `file://` 下载媒体、自动索引到全局素材库并导入工程 |
| `generate_proxies` | `asset_ids?[]` | 为 4K/HD 视频生成 720p H.264 代理文件 |
| `add_clip` | `asset_id`, `track?`, `start?`, `source_start?`, `duration?`, `inherit_delogo?` | 将素材放到时间线（自动联动音轨并按内容哈希继承全局素材库记忆的去水印框） |
| `add_title` | `text`, `start?`, `duration?`, `track?`, `size?`, `bold?`, `x?`, `y?` | 添加标题文字叠加片段 |
| `set_title_style` | `clip_id`, `text?`, `font_name?`, `size?`, `bold?`, `color?`, `x?`, `y?`, `animation?` | 修改标题样式、字体、颜色、位置与 GPU 入场动效（`fade_up`/`pop_bounce`/`slide_left`/`blur_reveal`/`zoom_in`） |
| `add_solid` | `start?`, `duration?`, `track?`, `r?`, `g?`, `b?`, `a?` | 添加纯色背景/遮罩片段 |
| `set_solid_color` | `clip_id`, `color` | 修改纯色片段颜色（`#RRGGBB` / `#RRGGBBAA`） |
| `move_clip` | `clip_id`, `start`, `track?` | 移动片段（含联动音轨）时间位置或跨轨移动 |
| `trim_clip` | `clip_id`, `start?`, `end?` | 精确裁剪片段入出点（裁头部自动顺移 `source_start`） |
| `split_clip` | `clip_id`, `at` | 在指定秒数处分割片段（含联动音轨） |
| `duplicate_clip` | `clip_id?`, `clip_ids?[]` | 复制片段到紧邻位置，保留联动音轨关系 |
| `delete_clips` | `clip_ids[]`, `ripple?` | 删除一个或多个片段（支持 `ripple: true` 波纹删除） |
| `detach_audio` | `clip_id` | 分离视频与联动音频 |

### C. 变速、动效、6 通道关键帧、调色与 GPU 特效（10 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `set_speed` | `clip_id?`, `clip_ids?[]`, `speed?`, `group_factor?`, `preserve_pitch?` | 设置恒定倍速（`0.25–4.0`）或整段联动变速，并控制纯 Rust WSOLA **保音高（`preserve_pitch`，默认 `true`）** |
| `set_speed_ramp` | `clip_id`, `preset?`, `start_speed?`, `mid_speed?`, `end_speed?` | 应用变速曲线（`hero_slowmo`、`ramp_in` 或 `none`） |
| `reverse_clip` | `clip_id` | 开启/关闭倒放（含联动音轨） |
| `freeze_frame` | `clip_id`, `at`, `duration?` | 在指定时间分割并插入定格画面 |
| `set_transform` | `clip_id`, `scale?`, `x?`, `y?`, `zoom_mode?`, `zoom_smooth?`, `reset?` | 设置缩放、位移与自动推拉镜（`in`/`out`/`in_out`/`none`） |
| `set_keyframes` | `clip_id`, `channel?`, `points?[]`, `clear?` | 写入 6 通道关键帧（`scale`/`x`/`y`/`rotation_deg`/`opacity`/`volume_db`）与缓动曲线 |
| `set_grade` | `clip_ids[]`, `look?`, `exposure?`, `contrast?`, `saturation?`, `reset?` | 调色与套用 8 款内置 3D 胶片 Look |
| `set_lut` | `clip_id`, `log_profile?`, `custom_lut_path?`, `lut_intensity?`, `clear?` | Camera Log 还原（`apple_log`/`sony_slog3`/`dji_dlog_m`）与加载 `.cube` 3D LUT |
| `set_effects` | `clip_id`, `blend_mode?`, `rotation_deg?`, `vignette?`, `film_grain?`, `bloom?`, `chromatic_aberration?`, `glitch?`, `light_leak?`, `camera_shake?`, `vhs?`, `blur_radius?`, `corner_radius?`, `chroma_key_*`, `delogo?`, `delogos?`, `clear?` | **GPU 混合模式（`normal`/`multiply`/`screen`/`add`）**、氛围着色器特效、色度抠像，以及最多 4 区域 **60fps GPU 实时去水印（`edge_inpaint` / `soft_blur` / `mosaic`）** |
| `set_transition` | `clip_id`, `kind`, `duration?` | 设置 10 款 GPU 入场转场：`dissolve`、`whip_pan`、`zoom_blur`、`flash_white`、`dip_to_black`、`slide_left`、`slide_up`、`glitch_cut`、`light_leak`、`circle_reveal` 或 `none` |

### D. 音频清理 EQ、插件化配音（TTS）、语音转文字（ASR）与口播精剪（6 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `set_audio` | `clip_id`, `gain_db?`, `fade_in?`, `fade_out?`, `audio_enhance?`, `preserve_pitch?` | 调节增益、淡入淡出、**纯 Rust 语音清理与 3 段 EQ（`audio_enhance`：预设字符串 `off`/`clear_voice`/`warm_podcast`/`background_music` 或详细参数对象）** 及 WSOLA `preserve_pitch`（自动同步至联动音轨） |
| `normalize_loudness` | `target_lufs?`, `duck_bgm_db?` | 全工程 ITU-R BS.1770 `-14 LUFS` 响度标准化 + 对白自动闪避 BGM |
| `generate_tts` | `text`, `voice?`, `speed?`, `provider?`, `plugin_id?`, `instruct?`, `reference_audio?`, `start?`, `track?`, `enable_captions?`, `duck_bgm?`, `base_url?`, `api_key?`, `model?` | 插件化文字转语音（支持 `qwen3_tts_mlx` / `kokoro_tts_mlx` / `chatterbox_mlx` / `cosyvoice_local` / `indextts2_local` / `fish_speech_local` 与内置引擎），生成 48kHz WAV 并自动对齐字幕、闪避 BGM |
| `get_transcript` | `asset_id`, `language?`, `srt_text?`, `include_vad?` | 语音识别或注入 SRT 字幕并返回词级时间戳与 VAD 静音段 |
| `set_captions` | `enabled?`, `hidden?`, `preset?`, `size?`, `y?`, `highlight?`, `outline?`, `text_color?`, `highlight_color?`, `outline_color?`, `clip_ids?[]`, `fix?`, `export_srt_path?`, `export_ass_path?` | 开关/样式化动态字幕（`cinema_minimal`/`viral_pop`/`clean_box`/`editorial_gold`）、词级纠错（`CaptionFix`）及导出 `.srt`/`.ass` |
| `cut_silences` | `remove_silences?`, `remove_fillers?`, `min_silence_s?`, `pad_s?`, `enable_captions?`, `keep_phrase?` | 口播一键去静音、去气口、去语气词或只保留指定词句 |

### E. 轨道、画幅、标记、播放与历史（9 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `add_track` | `kind` (`video`/`audio`/`text`) | 新增空白视频、音频或字幕文字轨道 |
| `set_track` | `track_id?`, `track?`, `hidden?`, `muted?`, `solo?`, `locked?`, `gain_db?` | 控制轨道静音/独奏/锁定/隐藏/增益 |
| `set_sequence` | `aspect?`, `width?`, `height?`, `fps?` | 修改工程画幅预设（`16:9`/`9:16`/`1:1`/`4:5`）、分辨率或帧率 |
| `set_marker` | `action` (`add`/`remove`), `time?`, `name?`, `tint?`, `marker_id?` | 添加或移除时间线标记/审片批注（要将已有批注标为已解决，先 `remove` 指定 `marker_id`，再在同 `time` 处 `add` 并传 `tint="green"`） |
| `delete_markers` | `marker_ids?[]`, `start_s?`, `end_s?`, `all?` | 按 ID、时间段或全部删除标记点 |
| `set_in_out` | `in?`, `out?`, `clear?` | 设置或清除播放/导出出入点区间 |
| `playback` | `action` (`play`/`pause`/`seek`), `time?` | 远程控制桌面监视器播放、暂停或定位播放头 |
| `history` | `action` (`undo`/`redo`) | 执行撤销/重做 |
| `save_project` | `path?` | 保存 `.ccut.json` 工程文件 |

### F. 参数化 SVG 模板、全局素材库与多平台发布套件（11 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `list_templates` | `project_path?` | 列出内置（`cinema_frame`、`story_card`）及外部参数化 SVG 模板与预设 |
| `render_template` | `template`, `out_path`, `preset?`, `params?`, `width?`, `height?`, `project_path?` | 将参数化 SVG 模板直接渲染为 `.svg` 或 `.png` |
| `add_template_clip` | `template`, `start`, `duration`, `preset?`, `params?`, `track?`, `fade_in?`, `fade_out?`, `width?`, `height?` | 生成并插入可二次编辑的参数化 SVG 模板片段（1 步原子撤销） |
| `update_clip_template` | `clip_id`, `preset?`, `params?` | 原地更新模板片段的预设/参数并自动刷新内容哈希缓存 |
| `library_config` | `default_dir?`, `reset_default?` | 查看或配置零拷贝全局素材库默认目录与根目录列表 |
| `library_add_root` | `path?`, `label?` | 注册本地目录为全局素材库根目录 |
| `library_scan` | `path?`, `fast?` | 增量扫描并索引素材元数据、标签与快速内容哈希 |
| `library_search` | `query?`, `orientation?`, `kind?`, `tag?`, `min_duration?`, `max_duration?`, `has_delogo?`, `limit?` | 按中英文关键词、氛围标签、横竖屏、类型或去水印记忆检索全局素材库 |
| `library_remember` | `path`, `tags?[]`, `notes?`, `delogos?[]`, `ranges?[]`, `replace_*?`, `clear_*?` | 按内容哈希持久化跨工程素材记忆（氛围标签、备注、最多 4 区域去水印框、高光区间） |
| `prepare_publish_kit` | `project_path?`, `video_path?`, `out_dir?`, `platforms?[]`, `overwrite?`, `cover_at_sec?`, `cover_crop_anchor?` | 自动派生 9:16/3:4/16:9 封面、提取歌词/字幕摘录、生成 `publish.json` 与合规检查报告 |
| `publish_video` | `manifest_path`, `platforms?[]`, `platform_overrides?`, `plugin_id?`, `chrome_profile?`, `skip_check?` | 合并各平台文案覆盖项、执行合规校验并调用发布插件 |

### G. AI 原生高级工作流、声明式分镜、定点手术修改与导出（14 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `apply_storyboard` | `storyboard?`, `storyboard_path?` | 编译声明式 `storyboard.json` 为完整多轨时间线（完整支持 `blend_mode`、`audio_enhance`、`preserve_pitch`、零配音重叠、128-bit TTS 缓存、GPU 去水印、`contain_blurred_bg`、调色、转场、标题、BGM 闪避与 `-14 LUFS`） |
| `inspect_at` | `time_s`, `render_frame?` | 检查 `time_s` 秒处所有活跃片段 ID 与属性（含 `effects.blend_mode`、`preserve_pitch`、`audio_enhance`、`fit_mode`、`svg_template`）、标记与字幕，并可选返回 GPU 实渲帧 JPEG |
| `patch_clip` | `clip_id?`, `time_s?`, `track?`, `blend_mode?`, `audio_enhance?`, `preserve_pitch?`, `scale?`, `x?`, `y?`, `zoom?`, `fit_mode?`, `blur_radius?`, `corner_radius?`, `vignette?`, `film_grain?`, `rotation_deg?`, `source_start_s?`, `start_s?`, `duration_s?`, `speed?`, `gain_db?`, `fade_in_s?`, `fade_out_s?`, `captioned?`, `opacity?`, `transition_in?`, `transition_duration_s?`, `delogos?`, `template_preset?`, `template_params?`, `note?` | 对指定片段原地执行手术级局部修改，并自动驱动实时审片 GUI 播放头跳转到该时间点 |
| `preview_range` | `start_s`, `end_s`, `output_path`, `quality?` | 仅渲染指定时间段 `[start_s, end_s]` 为局部预览 MP4（~1–2 秒完成），免全片重渲 |
| `auto_edit` | `request?` | 智能粗剪（口播去静音或音乐卡点自动剪辑） |
| `auto_reframe` | `aspect`, `track_subject?` | 智能主体追踪重构图（`9:16`/`1:1`/`4:5`/`16:9`），自动生成平滑平移关键帧 |
| `visual_critique` | `samples?`, `auto_fix?` | GPU 离屏抽帧与音频响度自检（0–100 评分）+ 一键自动修复 |
| `multi_agent_studio` | `brief?`, `aspect?`, `auto_fix?` | 5 位专精角色一键全流程成片（Director/Colorist/Captionist/Mixer/Critic） |
| `export_video` | `output_path`, `codec?`, `quality?`, `use_in_out?` | 导出严格 LGPL H.264 / 硬件 HEVC MP4 或 48kHz WAV |
| `export_status` | — | 查询当前导出进度与结果 |
| `export_interchange` | `format` (`fcpxml`/`edl`), `output_path` | 导出 FCPXML v1.10 或 CMX 3600 EDL 工程 |
| `begin_draft` | `token?` | 开启隔离草稿会话 |
| `commit_draft` | `token`, `label?` | 将草稿作为 1 个原子撤销步提交至实时时间线 |
| `discard_draft` | `token` | 丢弃草稿会话 |

---

## 4. 典型 AI Agent 端到端编排剧本

### 剧本 1：逐帧审片批注自动返工闭环（`v0.10.0`）
1. 用户在桌面端左侧 **「审片 (Review)」** 面板（`Shift+M` 或监视器 `📌`）打下逐帧批注并通知 Agent 返工。
2. Agent 调用 `get_review_pins(include_resolved=false, render_snapshots=true)`，读取每条未处理批注的精确 `timecode`、`frame_index`、`note`、`active_clips` 与实渲帧路径。
3. 开启 `begin_draft()`，逐条调用 `patch_clip` / `set_effects` / `set_audio` / `set_speed` 完成定点修复（如开启 `audio_enhance: "clear_voice"`、调整叠加层 `blend_mode: "screen"` 或关闭某段加速音效的 `preserve_pitch: false`）。
4. 用 `get_frame` / `preview_range` 核验画面与声音后，对已修复的批注通过 `set_marker(action="remove", marker_id=...)` + `set_marker(action="add", time=..., name=..., tint="green")` 标为已解决，最后调用 `commit_draft(label="完成逐帧审片返工")`。

### 剧本 2：声明式分镜集成混合模式、音频降噪 EQ 与保音高变速
```json
{
  "name": "产品发布短片",
  "aspect": "9:16",
  "fps": 30,
  "bgm": {
    "path": "bgm.wav",
    "gain_db": -12.0,
    "audio_enhance": "background_music"
  },
  "title_cards": [
    { "start": 0.0, "end": 2.5, "text": "CollieCut", "blend_mode": "screen" }
  ],
  "beats": [
    {
      "voiceover": {
        "text": "人声降噪清晰，加速不变调，光效叠加一步到位。",
        "audio_enhance": { "preset": "clear_voice", "noise_gate_db": -40.0 }
      },
      "overlays": [
        { "path": "flare.png", "blend_mode": "add", "opacity": 0.75 }
      ],
      "shots": [
        {
          "path": "demo.mp4",
          "speed": 1.35,
          "preserve_pitch": true,
          "audio_enhance": "warm_podcast",
          "blend_mode": "normal"
        }
      ]
    }
  ]
}
```

### 剧本 3：毫秒级定点手术修改 + 智能分段增量出片
1. `inspect_at(time_s=28.0, render_frame=true)` → 秒查该时刻精确 `clip_id`、当前 `blend_mode`/`audio_enhance`/`preserve_pitch` 并查看实渲画面。
2. `patch_clip(time_s=28.0, track="V1", fit_mode="contain_blurred_bg", audio_enhance="clear_voice")` 与 `patch_clip(time_s=28.0, track="V2", blend_mode="multiply")`。
3. `preview_range(start_s=26.5, end_s=30.0, output_path="/tmp/fix_28s.mp4")` → 1–2 秒导出局部预览复核。
4. CLI 最终成片交付：`colliecut --project edit.ccut.json --smart-render --render final.mp4`（仅脏段重渲，其余分段无损拼接）。

---

## 5. 剪辑师工作流 Skill 与插件扩展

- **剪辑师视角 Skill**：仓库内置 [skills/colliecut-video-editor/SKILL.md](../skills/colliecut-video-editor/SKILL.md)，运行 `colliecut --install-skills` 即可安装到 `~/.agents/skills/` 与 `~/.claude/skills/`。
- **自定义插件目录**：
  - macOS：`~/Library/Application Support/CollieCut/plugins/`（兼容 `~/.config/colliecut/plugins/`）
  - Windows：`%LOCALAPPDATA%\CollieCut\plugins\`
  - 示例清单见 [skills/colliecut-video-editor/examples/](../skills/colliecut-video-editor/examples/)。

## 6. Agent 开发注意事项与排错
- **严格 LGPL 编码器限制**：CollieCut 严禁调用 GPL 编码器（`libx264`/`libx265`）；`export_video` 会自动选择原生硬件编码（VideoToolbox / MediaFoundation / NVENC / QSV / AMF）或 BSD `libopenh264`。
- **锁轨保护**：若目标轨道已锁定（`locked: true`），修改类工具会返回明确错误；如需调整请先检查 `get_project` 或向用户确认后再调用 `set_track`。
- **端口冲突排查**：若连接 `http://127.0.0.1:17865/mcp` 失败，确认桌面端「设置 → 启用本地 MCP 服务」已开启，或通过 `--mcp-endpoint` 指向自定义端口。
