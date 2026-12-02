# CollieCut AI Agent 接入与 62 工具 MCP 操作手册

> **给 AI Agent（Claude Code / Cursor / Codex / Antigravity / 自定义 Agent）的权威接口、4 大场景 Skills、声明式 `storyboard.json` 编译器与插件编排指南**  
> English version: [AI_AGENT_GUIDE.md](AI_AGENT_GUIDE.md) · 用户手册：[USER_GUIDE.zh-CN.md](USER_GUIDE.zh-CN.md) · 声明式分镜示例：[examples/declarative_promo.storyboard.json](../examples/declarative_promo.storyboard.json)

---

## 0. 一键初始化 Agent 环境（推荐）

```bash
colliecut --doctor               # 输出 JSON 环境诊断（GPU、ASR、MLX、16 款插件、Skills）
colliecut --install-skills       # 一键安装全部 4 套官方剪辑 Skills 到 ~/.agents/skills 与 ~/.claude/skills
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
- 若未启动桌面端，可直接指定 `--project` 离线打开工程执行全部 62 个工具并保存：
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
2. 将后续 HTTP 请求发往 `http://127.0.0.1:17865/mcp?draft=draft_a1b2c3`（或在工具调用时传入 `token`）。
3. 用 `get_frame` / `visual_critique` 确认成片视觉效果满意后，调用 `commit_draft`（`label: "你的编辑摘要"`）一次性提交；若放弃则调用 `discard_draft`。

### 2.2 实时多光标协作（`AgentPresence`）
在 MCP `initialize` 握手中声明 `clientInfo.name`（例如 `"claude-code"`、`"cursor"`、`"codex"`、`"antigravity"`），CollieCut 桌面端会在时间线/媒体库/监视器上实时渲染对应品牌色的光标气泡，让用户直观看到 Agent 正在操作的片段与时间戳。

### 2.3 视觉闭环验证（Visual Critique Loop）
不要“盲剪”！每次完成排版、重构图、加标题或调色后，务必调用：
- `get_frame`（指定关键时间点 `time` 返回 Base64 JPEG 实渲画面，供多模态 LLM 肉眼审查）；
- 或 `visual_critique`（`auto_fix: true` 自动检测并修复空隙、黑帧、过曝/欠曝、标题溢出、字幕越界与 `-14 LUFS` 响度问题）。

---

## 3. 全部 62 个 MCP 工具分类速查

### A. 工程检查、插件发现与视觉理解（9 个 · 只读为主）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `get_project` | — | 获取完整工程状态（画幅、帧率、所有轨道/片段/转场/特效/字幕/标记/出入点） |
| `list_media` | `folder?` | 列出媒体库所有素材及其元数据、文件夹和已索引备注 |
| `search_media` | `query` | 全文检索文件名 + SQLite FTS5 视觉备注 + 语音字幕 |
| `analyze_media` | `asset_id` | 分析音频 BPM 节拍点或视频高能运动/构图评分 |
| `look_at_media` | `asset_id`, `count?` | 提取素材多帧拼图（Contact Sheet JPEG），供多模态模型“看片” |
| `note_media` | `asset_id`, `notes` | 写入/更新素材持久化视觉备注（SQLite FTS5） |
| `get_frame` | `time`, `max_side?` | 在时间线 `time` 秒处真实 GPU 离屏渲染一帧 JPEG |
| `list_looks` | — | 列出全部 8 款内置 3D 胶片 LUT 名称与描述 |
| `list_plugins` | `category?` (`tts`/`delogo`) | 列出所有内置及用户导入的配音（TTS）与去水印（Delogo）插件、可用状态、音色表与插件目录 |

### B. 素材入库、代理与基础剪辑（14 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `import_media` | `paths[]`, `folder?` | 导入本地文件或文件夹，可选直接归类到指定素材夹 |
| `download_media` | `url`, `filename?`, `folder?` | 从 HTTP/HTTPS 下载媒体并入库 |
| `generate_proxies` | `asset_ids?[]` | 为 4K/HD 视频生成 720p H.264 代理文件 |
| `add_clip` | `asset_id`, `track?`, `start?`, `source_start?`, `duration?` | 将素材放到时间线（视频含音频时自动联动生成音轨片段） |
| `add_title` | `text`, `start?`, `duration?`, `track?` | 添加标题文字叠加片段 |
| `set_title_style` | `clip_id`, `text?`, `size?`, `bold?`, `color?`, `x?`, `y?` | 修改标题内容、字号、加粗、十六进制颜色与位置 |
| `add_solid` | `color?`, `start?`, `duration?`, `track?` | 添加纯色背景/遮罩片段 |
| `set_solid_color` | `clip_id`, `color` | 修改纯色片段颜色（`#RRGGBB`） |
| `move_clip` | `clip_id`, `start`, `track?` | 移动片段时间位置或跨轨移动 |
| `trim_clip` | `clip_id`, `start?`, `duration?`, `source_start?` | 精确裁剪片段入出点 |
| `split_clip` | `clip_id`, `time` | 在指定秒数处分割片段（含联动音轨） |
| `duplicate_clip` | `clip_id`, `start?` | 复制片段到紧邻位置或指定时间 |
| `delete_clips` | `clip_ids[]`, `ripple?` | 删除一个或多个片段（支持 `ripple: true` 波纹删除） |
| `detach_audio` | `clip_id` | 分离视频与联动音频 |

### C. 变速、动效、6 通道关键帧、调色与创意特效（10 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `set_speed` | `clip_id`, `speed` | 设置恒定倍速（`0.1` – `8.0`） |
| `set_speed_ramp` | `clip_id`, `preset?`, `mid_speed?`, `points?` | 应用变速曲线（如 `hero_slowmo` 或自定义源时间速度曲线） |
| `reverse_clip` | `clip_id`, `reversed?` | 开启/关闭倒放 |
| `freeze_frame` | `clip_id`, `time`, `duration?` | 在指定时间插入定格画面 |
| `set_transform` | `clip_id`, `scale?`, `x?`, `y?`, `zoom?` | 设置缩放、位移或自动推拉镜（`in`/`out`/`in_out`/`none`） |
| `set_keyframes` | `clip_id`, `channel`, `points[]` | 写入 6 通道关键帧（`scale`/`x`/`y`/`rotation_deg`/`opacity`/`volume_db`）与缓动（`linear`/`hold`/`ease_in`/`ease_out`/`ease_in_out`/`cubic_bezier`） |
| `set_grade` | `clip_id`, `look?`, `exposure?`, `contrast?`, `saturation?`, `temperature?` | 调色与套用 8 款内置胶片 Look |
| `set_lut` | `clip_id`, `log_profile?`, `lut_path?`, `intensity?` | Camera Log 还原（`apple_log`/`slog3`/`dlog_m`）与加载 `.cube` 3D LUT |
| `set_effects` | `clip_id`, `rotation_deg?`, `vignette?`, `film_grain?`, `corner_radius?`, `chroma_key_*`, `delogo?` (`{enabled,x,y,w,h,feather,mode}`) | 旋转、暗角、颗粒、圆角画中画、绿幕/蓝幕抠像，以及 **60fps GPU 实时去水印（`edge_inpaint` / `soft_blur` / `mosaic`）** |
| `set_transition` | `clip_id`, `kind`, `duration?` | 设置入场转场：`dissolve` / `whip_pan` / `zoom_blur` / `none` |

### D. 音频、插件化配音（TTS）、语音转文字（ASR）与口播精剪（6 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `set_audio` | `clip_id`, `gain_db?`, `muted?`, `fade_in?`, `fade_out?` | 调节音量增益、静音与淡入淡出 |
| `normalize_loudness` | `target_lufs?`, `duck_bgm_db?` | 全工程 ITU-R BS.1770 `-14 LUFS` 响度标准化 + 对白自动闪避 BGM |
| `generate_tts` | `text`, `voice?`, `speed?`, `provider?`, `plugin_id?`, `instruct?`, `reference_audio?`, `start?`, `track?`, `enable_captions?`, `duck_bgm?`, `base_url?`, `api_key?`, `model?` | **插件化文字转语音（支持情绪指令与声纹克隆）**：优先支持预置开源顶流插件（`provider: "custom_plugin"`，`plugin_id`: `qwen3_tts_mlx` / `kokoro_tts_mlx` / `cosyvoice_local` / `indextts2_local` / `fish_speech_local` / `chatterbox_mlx`），以及 `edge_neural` / `aliyun_dashscope` / `local_neural` / `openai_compat` / `local_system`，生成 48kHz WAV 并自动对齐字幕、闪避 BGM |
| `get_transcript` | `asset_id`, `language?`, `srt_text?`, `include_vad?` | 语音识别或注入 SRT 字幕并返回词级时间戳与 VAD 静音段 |
| `set_captions` | `enabled?`, `size?`, `y?`, `highlight?`, `outline?`, `fixes?`, `export_srt_path?`, `export_ass_path?` | 开关/样式化动态字幕、词级错字修复（`CaptionFix`）及导出 `.srt`/`.ass` |
| `cut_silences` | `min_silence_s?`, `padding_s?`, `remove_fillers?`, `keep_phrase?` | 口播一键去静音、去气口、去语气词或只保留指定词句 |

### E. 轨道、画幅、标记、播放与历史（9 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `add_track` | `kind` (`video`/`audio`) | 新增空白视频或音频轨道 |
| `set_track` | `track`, `muted?`, `solo?`, `locked?`, `hidden?`, `gain_db?`, `delete?` | 控制轨道静音/独奏/锁定/隐藏/增益或删除空轨 |
| `set_sequence` | `aspect?`, `width?`, `height?`, `fps?` | 修改工程画幅预设（`16:9`/`9:16`/`1:1`/`4:5`）、分辨率或帧率 |
| `set_marker` | `time`, `name?`, `tint?` | 在时间线添加带颜色的标记点 |
| `delete_markers` | `marker_ids?[]`, `all?` | 删除指定或全部标记点 |
| `set_in_out` | `in_point?`, `out_point?`, `clear?` | 设置或清除播放/导出出入点区间 |
| `playback` | `action` (`play`/`pause`/`seek`), `time?` | 远程控制桌面监视器播放、暂停或定位播放头 |
| `history` | `action` (`status`/`undo`/`redo`) | 查询撤销栈状态或执行撤销/重做 |
| `save_project` | `path?` | 保存 `.ccut.json` 工程文件 |

### F. AI 原生高级工作流、定点手术修改与导出（14 个）
| 工具名 | 核心参数 | 说明 |
| :--- | :--- | :--- |
| `auto_edit` | `request`, `music_pref?` | 智能粗剪（口播去静音或音乐卡点自动剪辑） |
| `auto_reframe` | `aspect`, `track_subject?` | 智能主体追踪重构图（`9:16`/`1:1`/`4:5`/`16:9`），自动生成平滑平移关键帧 |
| `visual_critique` | `sample_count?`, `auto_fix?` | GPU 离屏抽帧与音频响度自检（0–100 评分）+ 一键自动修复 |
| `apply_storyboard` | `storyboard?`, `storyboard_path?` | 编译声明式 `storyboard.json` 为完整多轨时间线（零配音重叠、128-bit TTS 内容缓存、GPU 去水印、`contain_blurred_bg`、调色、转场、标题、BGM 闪避与 `-14 LUFS`） |
| `inspect_at` | `time`, `include_frame?`, `max_side?` | 检查 `time`（秒）处所有活跃视频/音频/标题片段 ID、属性、标记与字幕，并可同时返回 GPU 实渲帧 Base64 JPEG |
| `patch_clip` | `clip_id`, `start?`, `duration?`, `source_start?`, `scale?`, `x?`, `y?`, `zoom?`, `fit_mode?`, `blur_radius?`, `look?`, `exposure?`, `contrast?`, `saturation?`, `temperature?`, `title_text?`, `title_size?`, `title_color?`, `title_x?`, `title_y?`, `gain_db?`, `muted?`, `transition?`, `speed?`, `delogos?` | 对指定片段原地执行手术级局部修改，并自动驱动实时审片 GUI 播放头跳转到该片段 |
| `preview_range` | `start`, `end`, `output_path`, `quality?` | 仅渲染指定时间段 `[start, end]` 为局部预览 MP4（~1–2 秒完成），免全片重渲 |
| `multi_agent_studio` | `brief?`, `aspect?`, `auto_fix?` | 5 位专精角色一键全流程成片（Director/Colorist/Captionist/Mixer/Critic） |
| `export_video` | `output_path`, `codec?`, `quality?`, `use_in_out?` | 导出严格 LGPL H.264 / 硬件 HEVC MP4 或 48kHz WAV |
| `export_status` | — | 查询当前导出进度与结果 |
| `export_interchange` | `format` (`fcpxml`/`edl`), `output_path` | 导出 FCPXML v1.10 或 CMX 3600 EDL 工程 |
| `begin_draft` | `token?` | 开启隔离草稿会话 |
| `commit_draft` | `token?`, `label?` | 将草稿作为 1 个原子撤销步提交至实时时间线 |
| `discard_draft` | `token?` | 丢弃草稿会话 |

---

## 4. 典型 AI Agent 端到端编排剧本

### 剧本 1：从素材目录全自动制作 9:16 竖屏配音短视频
1. `begin_draft` → 获取 `draft_token`（后续全部携带 `?draft=<token>`）。
2. `import_media`（`paths: ["/path/to/clips"]`）→ 获取各素材 `asset_id`。
3. `look_at_media` 浏览素材拼图并用 `note_media` 写好镜头描述。
4. `add_clip` 按故事顺序排入 `V1`，片段衔接处用 `set_transition`（`kind: "whip_pan"` 或 `"dissolve"`）。
5. `auto_reframe`（`aspect: "9:16"`, `track_subject: true`）自动完成竖屏主体居中追踪。
6. `generate_tts`（`text: "你的旁白文案"`, `voice: "auto"`, `enable_captions: true`, `duck_bgm: true`）一键配音 + 生成卡拉 OK 字幕 + 压低 BGM。
7. `set_grade`（`look: "Film print"`）统一胶片调色，再调用 `visual_critique`（`auto_fix: true`）确保评分接近 100/100。
8. `get_frame` 抽查 2–3 个关键画面确认无遮挡后，`commit_draft` 提交，按需 `export_video` 导出成片。

### 剧本 2：口播长视频一键精剪与字幕精校
1. `import_media` → `add_clip` → `get_transcript`（识别或注入 `.srt`）。
2. `cut_silences`（`min_silence_s: 0.45`, `padding_s: 0.08`, `remove_fillers: true`）。
3. 检查 `get_transcript` 返回的错别字，调用 `set_captions` 传入 `fixes` 精准纠错并导出 `.srt`/`.ass`。
4. `normalize_loudness`（`target_lufs: -14.0`）统一响度，再用 `visual_critique` 终检。

### 剧本 3：毫秒级定点修改 + 智能分段增量出片（`v0.4.0`）
1. 用户反馈：“第 28 秒这里画面截掉了，改成完整原画加虚化背景，再把标题上移一点。”
2. `inspect_at(time=28.0, include_frame=true)` → 秒查该时刻精确 `clip_id` 并看当前帧画面。
3. `patch_clip(clip_id="clip_v1_4", fit_mode="contain_blurred_bg")` 与 `patch_clip(clip_id="clip_v2_4", title_y=0.14)`（实时审片窗自动跳转定位到第 28 秒）。
4. `preview_range(start=26.5, end=30.0, output_path="/tmp/fix_28s.mp4")` → 1–2 秒导出局部预览复核。
5. CLI 最终成片交付：`colliecut --project edit.ccut.json --smart-render --render final.mp4`（仅脏段重渲，其余分段零重编码无损拼接，提速 5–15×）。

---

## 5. 剪辑师工作流 Skill 与插件扩展

### 5.1 安装剪辑师视角 Skill（`colliecut-video-editor`）
仓库内置专业剪辑师工作流 Skill：[skills/colliecut-video-editor/SKILL.md](../skills/colliecut-video-editor/SKILL.md)（包含 6 阶段规范：看片审素材 → **创意分歧主动询问用户决策** → 配音定节奏 → Draft 隔离剪辑 → 实渲帧视觉质检 → 交付）。复制到全局技能目录即可被 Claude Code / Cursor / Codex / Antigravity 自动发现：
```bash
mkdir -p ~/.agents/skills/colliecut-video-editor
cp -R skills/colliecut-video-editor/. ~/.agents/skills/colliecut-video-editor/
```

### 5.2 插件目录与自定义 JSON 插件模板
CollieCut 自动扫描用户插件目录中的 `.json` 清单（或在 GUI 中点击 **`+ 导入插件 (.json)`** 导入）：
- macOS：`~/Library/Application Support/CollieCut/plugins/`（同时兼容 `~/.config/colliecut/plugins/`）
- Windows：`%LOCALAPPDATA%\CollieCut\plugins\`
- 示例模板见 [skills/colliecut-video-editor/examples/](../skills/colliecut-video-editor/examples/)（含阿里云 CosyVoice、本地 CLI TTS 与 IOPaint LaMa 去水印模板）。

## 6. Agent 开发注意事项与排错
- **严格 LGPL 编码器限制**：CollieCut 严禁调用 GPL 编码器（`libx264`/`libx265`）；`export_video` 会自动选择原生硬件编码（VideoToolbox / MediaFoundation / NVENC / QSV / AMF）或 BSD `libopenh264`。
- **锁轨保护**：若目标轨道已锁定（`locked: true`），修改类工具会返回明确错误；如需调整请先检查 `get_project` 或向用户确认后再调用 `set_track`。
- **端口冲突排查**：若连接 `http://127.0.0.1:17865/mcp` 失败，确认桌面端「设置 → 启用本地 MCP 服务」已开启，或通过 `--mcp-endpoint` 指向自定义端口。
