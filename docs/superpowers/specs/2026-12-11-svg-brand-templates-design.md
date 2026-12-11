# CollieCut 参数化 SVG 品牌画框与序言卡模板系统设计文档

- **日期**：2026-12-11
- **状态**：待用户终审（Ready for Approval — 已完成独立盲审并收敛全部工程边界）
- **适用范围**：CollieCut（`crates/project-model`, `crates/media-engine`, `crates/mcp-server`, `crates/app-egui`, `schemas/`, `skills/`）

---

## 1. 背景与目标（Intent & Why）

回顾近期在 CollieCut 上产出的 10 部真实 MV 工程（如《生日快乐》《深夜才下班的人》《我_人格分屏终极版》《我在朋友的梦里开车去他家》），创作者已经沉淀出非常稳定的系列化视觉语言，但制作画框和开场序言卡仍存在 4 个明显摩擦：

1. **强依赖外部 macOS 脚本**：尽管 CollieCut v0.6.3 已内置纯 Rust 跨平台 `resvg` 引擎，当前工作流仍需运行 macOS 专属的 `render_header.swift` 生成 `cards/header_top.png`，并用手工脚本生成 `prologue_card.png` / `card_01..03.png`。
2. **手算时间线总时长易出错**：常驻画框 `header_top.png` 需人工放进某个 beat 的 `overlays` 并手算剩余全片时长（如 `144.4s`、`239.6s`），一旦调整序言或镜头时长就容易对不齐。
3. **动态字宽与多行排版难以用静态模板解决**：歌名长度从 2 字（《我》）到 11 字（《我在朋友的梦里开车去他家》）变化很大，右侧 `2×2` 印章需随标题宽度动态右移且让「标题 + 印章」整体居中；序言卡正文 3–7 行不等，需自动垂直居中，且存在「全屏暖纸」与「上下黑边 + 中间半透明压视频」两种形态。
4. **审片改字链路长**：导出前若发现副标题或金句错了一个字，无法在 CollieCut GUI 里直接改字重渲，必须退回外部脚本重新生成 PNG 再刷新工程。

本设计的目标是：**在 CollieCut 内置一套零新依赖、跨平台（macOS / Windows / Linux 一致）的混合双轨参数化 SVG 模板系统，原生覆盖「全片常驻品牌画框（`cinema_frame`）」与「开场序言/过渡卡（`story_card`）」，同时支持用户外部 `.svg` 模板扩展与 GUI 原位改字实时重渲。**

---

## 2. 目标、非目标与反目标（Goals / Non-Goals / Anti-Goals）

### Goals（必须达成）
- **像素级精准动态排版（纯 Rust → SVG → `resvg`）**：复用 `media-engine` 已有的 `resvg`/`usvg` + `CrossPlatformFontResolver` 真实字形测量，精准计算中英文混排标题宽度，保证长短歌名与右侧 `2×2` 印章始终严格居中不碰撞；序言卡支持多行诗句自动换行与垂直居中。
- **开箱即用两大通用模板族**：
  - `cinema_frame`（全片常驻画框）：内置 `cream`（暖米纸绘本风）、`dark`（暗黑胶片风）、`minimal`（极简通用无装饰风）预设；印章文字 `seal_text` 100% 参数化（留空即不画印章，绝不把个人品牌硬编码进开源引擎）。
  - `story_card`（开场序言 / 过渡卡）：内置 `paper_prologue`（全屏暖纸/暗纸细框 + 底部印章）与 `cinema_scrim`（上下纯黑/暖纸遮罩 + 中间 `16:9` 半透明暗幕透底层视频）。
- **声明式自动对齐时长**：`storyboard.json` 新增顶层 `brand_frame`，支持 `start_after_beat`（如跳过序言 beat）与默认 `duration: "auto"`（自动铺满至全片结束）；`beats[].overlays[]` 中使用 `template` 时若省略 `duration`，默认继承当前 beat 时长。
- **外部自定义 SVG 模板可扩展**：支持用户将自定义 `<id>.json + <id>.svg` 放入 `templates/` 目录（项目级或全局应用目录），通过同一套 `template + params` 机制调用。
- **CLI / MCP / GUI 三端贯通**：CLI `colliecut templates` & `colliecut render-template`；MCP `list_templates` / `render_template` / `update_clip_template`；GUI Inspector 选中模板生成的 Clip 可直接改文案/主题并一键原位重渲刷新 60fps 预览（支持 Undo）。
- **100% 向后兼容**：旧 `.ccut.json` 与 `storyboard.json` 无需改动即可继续打开和编译。

### Non-Goals（明确不做）
- **不做可视化拖拽式 SVG 模板设计器**（Phase 1 只提供 Inspector 参数表单编辑，不造 Figma/Canva）。
- **不引入嵌入浏览器、JS 运行时或任何新 Cargo 第三方依赖**（完全复用现有 `resvg` / `usvg` / `serde` / `egui`）。
- **不做复杂逐帧动效模板（如 Lottie / After Effects）**（动态动效仍由现有 `MotionRender` 插件负责；SVG 模板专注高质量静态矢量画框、印章、序言卡与标题卡，配合 CollieCut 自身 GPU `fade_in`/`fade_out`/转场使用）。

### Anti-Goals（坚决避免）
- **禁止硬编码个人品牌名到 CollieCut 核心默认行为**：例如“低速滑行”只作为调用参数（`seal_text` / `eyebrow`）写在用户分镜或用户 Skill 中，不写死为开源软件的默认水印。
- **禁止静默丢弃外部 SVG 模板中的 XML 特殊字符导致 SVG 解析崩溃**：所有参数插入 SVG 前必须做严格 XML 转义，并对用户模板 ID 做路径穿越校验。
- **禁止改完模板参数后 GPU 纹理缓存不刷新**：GUI 原位重渲后必须保证预览监视器与导出立刻呈现新画面。

---

## 3. 方案权衡（Approaches Considered）

| 方案 | 做法 | 核心优势 | 主要代价/风险 | 结论 |
| --- | --- | --- | --- | --- |
| **方案 1**：纯静态 SVG 字符串模板（`{{var}}` 替换） | 所有模板都是静态 `.svg` 文件，Rust 只做字符串替换 | 代码极少 | 无法根据 2 字 vs 11 字标题自适应缩字号并动态定位右侧印章；SVG `<text>` 无法对变长序言卡多行垂直居中 | 否决作为唯一方案（仅保留作为用户自定义扩展通道） |
| **方案 2（已选定）**：混合双轨模板引擎（Rust 参数化排版生成 SVG + 外部 `.svg` 模板扩展） | 内置 `cinema_frame` / `story_card` 用 Rust + `usvg` 实测字宽生成精准 SVG；同时支持用户目录外部 `.json + .svg` 模板 | 零新依赖、三平台排版像素一致、长短标题+印章绝不撞字、多行序言自动居中，且支持 GUI 原位改字重渲 | 需在 `media-engine` 维护约 400–600 行干净的 SVG 生成器与字宽测量 | **选定** |
| **方案 3**：嵌入 Headless 浏览器 / HTML Flexbox 渲染 | 用 HTML/CSS 排版后截图 | 布局表达力强 | 违背 CollieCut 纯 Rust 轻量跨平台架构，引入数百 MB 依赖与冷启动开销 | 否决 |

---

## 4. 详细设计

### 4.1 工程模型扩展（`crates/project-model/src/model.rs`）

在 `project-model` 中新增轻量、完全向后兼容的绑定结构：

```rust
/// Parametric SVG template metadata attached to a compiled `ClipKind::Image` clip,
/// enabling lossless in-place editing & re-rendering from GUI Inspector or MCP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgTemplateBinding {
    pub template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
}
```

在 `Clip` 上新增单个可选字段：
```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub svg_template: Option<SvgTemplateBinding>,
```

- 模板编译出的最终产物仍然是标准 `.svg` 文件，绑定为普通 `ClipKind::Image` + `MediaAsset`；GPU 合成器、Smart Segment Render 哈希、MP4 导出、自动封面采样均**零改动直接兼容**。
- 当用户通过 GUI Inspector 或 MCP 修改模板参数时，重新生成新的内容哈希 `.svg` 文件（或覆盖并更新 asset 路径）并同步更新 `clip.svg_template` 与 `asset`，形成单步可撤销（Undo）操作。

---

### 4.2 精准字宽测量与混合双轨 SVG 模板引擎（`crates/media-engine/`）

#### A. 真实字形宽度测量（`crates/media-engine/src/svg_loader.rs`）
新增辅助函数：
```rust
pub fn measure_svg_text_width(
    text: &str,
    font_family: &str,
    font_size: f32,
    bold: bool,
    letter_spacing: f32,
) -> f32
```
- 构造极简单行 `<svg><text ...>` 片段，调用已有的 `CrossPlatformFontResolver` + `usvg::Tree::from_str` 进行真实 OpenType / CJK 整形，读取文本节点的 `abs_bounding_box().width()`；
- 若空字符串返回 `0.0`；若极端环境缺失字体，自动回退为安全启发式估算（CJK 全角 `1.0 * font_size`，ASCII 半角 `0.56 * font_size`，加上 `(char_count - 1) * letter_spacing`），绝不 panic。

#### B. 内置参数化模板族（`crates/media-engine/src/svg_templates.rs`）

所有内置模板均按目标画布尺寸 `(width, height)` 生成（默认竖屏 `1080×1920`），并明确多画幅约束避免静默畸变：
- **`cinema_frame` 与 `story_card(cinema_scrim)`（竖屏画窗布局）**：按真实 `window_aspect` 计算透明窗高度（如 `16:9` 时 `win_h = width * 9 / 16`），要求画布为竖屏且保留足够上下留白区（`height > width` 且 `height - win_h >= height * 0.25`，天然支持 `9:16` 与 `4:5`，并在 `1080×1920` 下严格锚定 `y = 656..1264`）。若在横屏（`16:9`）或方图（`1:1`）上调用，**直接快速报错**并提示需使用竖屏画布或改用 `paper_prologue`。
- **`story_card(paper_prologue)`（全屏居中信笺卡）**：自适应任意画幅（`9:16`、`4:5`、`1:1`、`16:9` 均可正常居中排布）。

##### 1. 模板族一：`cinema_frame`（全片常驻品牌画框）
- **预设（`preset`）**：
  - `cream`（默认暖米纸绘本风）：底色 `#FAF6EE`，细边 `#E4DAC9`，主标题 `#3C2F23`，眉题 `#947D63`，副标题 `#BE5B34`，金句 `#9E8C75`，印章 `#C84B31`，默认 `sparkles: true`。
  - `dark`（暗黑胶片风）：底色 `#080808`，细边 `#383530`，主标题 `#F5EFE4`，眉题 `#9E968A`，副标题 `#C9BDA8`，金句 `#8F877A`，印章 `#C84B31`，默认 `sparkles: false`。
  - `minimal`（通用极简风）：与 `dark` / `cream` 由 `theme` 控制，默认无闪烁星芒、无分隔线或细微分隔线、无印章。
- **参数（`params`）**：
  - `theme`: `"cream"` | `"dark"`（覆盖预设默认主题）
  - `eyebrow`: `string`（眉题，如 `"低速滑行  ·  夏日热血摇滚"`，空则隐藏）
  - `title`: `string`（主标题，如 `"我在朋友的梦里开车去他家"`）
  - `subtitle`: `string`（副标题，空则隐藏）
  - `motto`: `string`（底部居中金句，自动加 `·  <motto>  ·`，空则隐藏）
  - `seal_text`: `string`（可选印章文字，如 `"低速滑行"`；**留空或省略则不绘制印章**。4 字自动排为 `2×2` 红框方章，2–3 字单行居中，>4 字取前 4 字并输出 warning）
  - `font`: `string`（默认 `"Songti SC"`，自动经 `CrossPlatformFontResolver` 跨平台映射）
  - `sparkles`: `bool`（装饰四角星芒）
  - `window_aspect`: `"16:9"`（默认，透明窗 `y = 656..1264`）| `"4:3"` | `"1:1"`
  - 可选色彩覆盖：`bg_color`、`title_color`、`subtitle_color`、`seal_color`（Hex 格式校验）。
- **自适应居中算法（解决 2 字 vs 14 字标题 + 印章不撞字）**：
  1. 初始按标题字符数选基准字号与字距：`<= 6` 字用 `84px / kern 10`；`7..=10` 字用 `72px / kern 5`；`>= 11` 字用 `62px / kern 3`。
  2. 用 `measure_svg_text_width` 实测标题宽度 `title_w`，计算 `group_w = title_w + (if has_seal { gap + seal_size } else { 0 })`。
  3. 若 `group_w > max_safe_width`（`width - 96`，即 `984px`），按比例平滑缩减 `font_size`（下限 `42px`）并重测一次，保证超长歌名也绝不贴边或溢框。
  4. 精确计算 `title_x = (width - group_w) / 2.0`，`seal_x = title_x + title_w + gap`，整体严格视觉居中！

##### 2. 模板族二：`story_card`（开场序言卡 / 故事文字卡 / 片尾卡）
- **预设（`preset`）**：
  - `paper_prologue`（全屏暖纸/暗纸信笺风，复刻《我在朋友的梦里开车去他家》序言卡）：
    - 全画布不透明纸色底（`#FAF6EE` / `#080808`）+ 纤细内矩形边框（四周留白 `72px`）+ 对角星芒（`cream` 主题可选）；
    - 上方居中 `eyebrow` + 细短分隔线；
    - 中央多行诗句自动垂直居中（`line_height = font_size * 1.78`）；
    - 下方可选居中 `2×2` 红印章（`seal_text` 非空时绘制）。
  - `cinema_scrim`（上下暗边 + 中间 `16:9` 半透明暗幕透视频，复刻《我_人格分屏终极版》`card_01..03`）：
    - 上下不透明遮罩（`y = 0..656` 与 `y = 1264..1920`）；
    - 中央 `16:9` 窗覆盖 `rgba(0, 0, 0, scrim_opacity)`（默认 `0.58`，`cream` 主题可选暖纸半透膜），透过半透明幕布隐约可见底层开场视频；
    - 窗内垂直居中排布 `eyebrow` + 多行正文（字号随行数自适应，确保 2–8 行全部落在安全区内不溢出窗框）。
- **参数（`params`）**：
  - `theme`: `"cream"` | `"dark"`
  - `eyebrow`: `string`（如 `"低速滑行 · 序"`）
  - `lines`: `string[]`（显式逐行数组）或 `body`: `string`（按 `\n` 分行；单行过宽时按 `measure_svg_text_width` 自动安全折行）
  - `seal_text`: `string`（可选底部印章，空则隐藏）
  - `motto`: `string`（可选底部落款）
  - `font`: `string`（默认 `"Songti SC"`）
  - `scrim_opacity`: `f32`（`0.0..=1.0`，仅 `cinema_scrim` 生效，默认 `0.58`）
  - `sparkles`: `bool`

#### C. 外部用户自定义 SVG 模板（`templates/`）
- **搜索路径（优先级从高到低）**：
  1. `<project_dir>/templates/`（单项目专属模板）
  2. `default_templates_dir()`（全局用户模板目录：`~/Library/Application Support/CollieCut/templates` / `%APPDATA%\CollieCut\templates` / `~/.config/colliecut/templates`，支持 `COLLIECUT_TEMPLATES_DIR` 环境变量覆写）
  3. 随应用分发的 `<resources>/templates/`（如存在）
- **保留 ID 保护**：内置模板 ID（`cinema_frame`、`story_card`）为保留名；外部目录若出现同名文件一律忽略并输出 warning，防止误覆盖破坏内置模板。
- **清单格式（`<id>.json` + `<id>.svg`）**：
  - `<id>.json` 使用显式类型描述数组（同时驱动 `colliecut templates`、`list_templates` 与 GUI Inspector 表单）：
    ```json
    {
      "id": "my_badge",
      "name": "My Channel Badge",
      "name_zh": "频道角标",
      "kind": "overlay",
      "default_width": 1080,
      "default_height": 1920,
      "presets": { "dark": { "bg_color": "#111111" } },
      "params": [
        { "name": "title", "type": "string", "label": "标题", "default": "", "required": true },
        { "name": "lines", "type": "multiline", "label": "正文", "default": "" }
      ]
    }
    ```
    支持 `type`：`string` | `multiline` | `bool` | `color` | `number`；`presets` 仅做扁平参数默认值覆写，不引入复杂模板 AST/条件语法。
- **安全替换规则**：
  - 校验 `id` 仅含 `[A-Za-z0-9_-]`（拒绝路径穿越）；
  - `{{param_name}}` 全部执行 XML 转义（`& < > " '`）；
  - 特殊多行辅助 `{{lines_tspan:x=540,dy=68}}` 自动把 `lines`/`body` 展开为安全转义的 `<tspan x="540" dy="...">...</tspan>` 序列。

---

### 4.3 Storyboard 2.0 编译器扩展（`crates/mcp-server/src/storyboard.rs` & `schemas/storyboard.schema.json`）

1. **新增顶层 `brand_frame: Option<StoryboardBrandFrame>`**：
   ```json
   "brand_frame": {
     "template": "cinema_frame",
     "preset": "cream",
     "start_after_beat": 1,
     "fade_in": 0.45,
     "fade_out": 2.0,
     "track": "V2",
     "params": {
       "eyebrow": "低速滑行  ·  夏日热血摇滚",
       "title": "我在朋友的梦里开车去他家",
       "subtitle": "一脚油门，一起浪到天涯",
       "motto": "夏风吹过篱笆，笑声挂满枝桠",
       "seal_text": "低速滑行"
     }
   }
   ```
   - **时间区间解析规则（消除手算时长）**：
     - 起点：优先用显式 `start`（秒）；否则若指定 `start_after_beat: N`（1-based，例如 `1` 表示跳过第 1 个序言 beat），起点等于第 `N` 个 beat 结束时间（若 `N > beats.len()` 返回明确编译错误）；否则默认为 `0.0`。
     - 终点/时长：若显式指定 `duration`（数字秒数）或 `end`（秒）则按显式值；否则（省略或 `"auto"`）**自动延伸至整条时间线终点**（`max(beats_end, bgm_end)`，确保铺满片尾淡出）。
   - **轨道分层与防覆盖规则（解决 `resolve_overlaps` 冲突）**：
     - `brand_frame` 默认占位 `V2`（在 `V1` 视频之上、原生 `subtitles` 之下）；
     - 编译器在 beat 编排阶段即预留 `brand_frame` 所在区间（例如 `start_after_beat: 1` 之后）的 `V2` 轨道：序言 beat（在 `brand_frame` 起点之前）的 `story_card` 正常落在 `V2`；而落入 `brand_frame` 时间区间内的任意 `beat.title` 或 `beat.overlays`（如中场过场卡、结尾卡或画中画角标）**自动溢出到 `V3+`（位于 `brand_frame` 之上）**，既不会被 `resolve_overlaps` 截断删除，也不会被画框遮住。

2. **`StoryboardOverlay` 与 `StoryboardShot` 原生支持 `template`**：
   ```json
   {
     "marker": "Prologue_StoryCard",
     "duration": 7.6,
     "overlays": [
       {
         "template": "story_card",
         "preset": "paper_prologue",
         "fade_in": 0.6,
         "fade_out": 0.55,
         "params": {
           "eyebrow": "低速滑行  ·  序",
           "lines": [
             "一天早上，",
             "朋友说梦到了我们几个人去他家里玩耍，",
             "我们8个人坐在一辆小车里……"
           ],
           "seal_text": "低速滑行"
         }
       }
     ],
     "shots": [...]
   }
   ```
   - 当 `overlay.template` 存在时，`path` 与 `svg` 可省略；
   - 若 `overlay.duration` 省略，自动继承父 beat 的编译时长（再也不用写两遍 `7.6`！）；
   - 编译产物写入 `<project_dir>/cards/tpl_<template>_<hash12>.svg`（内容哈希去重，Smart Segment Render 缓存完全命中），并在生成的 `Clip` 上填充 `clip.svg_template = Some(SvgTemplateBinding { ... })`。

---

### 4.4 CLI / MCP / GUI 集成

1. **CLI（`crates/app-egui/src/agent_cli.rs` & `crates/mcp-server/src/surgical.rs`）**：
   - `colliecut templates`：输出 JSON 格式的所有内置与用户外部模板清单（含 `id`, `kind`, `presets`, `params`）。
   - `colliecut render-template <TEMPLATE_ID> [--preset <PRESET>] [--params <JSON_OR_FILE>] [--width W] [--height H] --out <OUT.SVG|OUT.PNG>`：
     - 后缀为 `.svg` 时写出标准 SVG XML；后缀为 `.png` 时直接走 `resvg` 栅格化输出 PNG（便于 1 秒看图质检）。
   - `colliecut patch`（`surgical.rs`）：同步支持 `template_preset` 与 `template_params` 原位手术修改（重渲 `.svg` 并复用现有 `.ccut.json` + `.focus.json` 写盘机制，无缝驱动 `--watch` 实时跳帧预览）。
2. **MCP（`crates/mcp-server/src/tools/`）**：
   - `list_templates`：列出可用内置与外部模板及参数说明。
   - `render_template`：按参数渲染模板到 `.svg` 或 `.png` 文件，并返回路径与尺寸（供 AI Agent 调 `look_at_media` 或直接审图）。
   - `add_template_clip`：面向非 `storyboard.json` 的实时 MCP 剪辑会话，按参数生成 `.svg` 并在指定 `track` / `start` / `duration` 插入带 `SvgTemplateBinding` 的可编辑模板 Clip（单步 Undo + 跳帧）。
   - `update_clip_template`：沿用现有 MCP `patch_clip` 约定（仅 `mutate_active` 内存单步 Undo + 发射 `PlaybackCommand::Seek` 给在线 GUI，不隐式覆写磁盘 `.ccut.json`，磁盘持久化由显式 `save_project` 负责）；接收 `clip_id`、`preset?`、`params`（局部 merge 覆写），重渲 `.svg` 并原子更新项目内对应 `MediaAsset` 与 `clip.svg_template`。
3. **GUI Inspector（`crates/app-egui/src/ui/inspector.rs` + `main.rs`）**：
   - 一期聚焦**原位编辑已有模板 Clip**（不在一期另建独立“插入模板商城弹窗”，新建模板 Clip 走 `storyboard.json` 或 MCP `add_template_clip`）；
   - 选中带有 `clip.svg_template.is_some()` 的 Clip 时，在右侧 Inspector 顶部渲染 **「Template / 模板参数」** 卡片：
     - 显示模板名、主题/预设下拉切换（`cream` / `dark` / `paper_prologue` / `cinema_scrim`）；
     - 针对 `cinema_frame` 展示 `Eyebrow / Title / Subtitle / Motto / Seal` 文本输入框；针对 `story_card` 展示 `Eyebrow` + 多行 `Lines` 文本编辑框 + `Seal`；针对外部自定义模板按 `<id>.json` 的 `params` 描述动态渲染表单；
     - 点击 **「Apply / 应用更新」** → 调用 `media_engine::svg_templates::render_template_svg` 生成新 `.svg` 文件到 `<project_dir>/cards/`（若未保存项目则写入临时缓存目录）→ 原子更新 `Project` 中该 Clip 的 `asset_id` 与 `svg_template`（进入 Undo 历史，并自动刷新 `TimelineDecoderPool` / GPU 图像缓存），预览窗实时变字！
4. **Skill 升级**：
   - 升级 `skills/colliecut-video-editor/SKILL.md`（补充 `brand_frame`、`story_card`、`colliecut templates`、`colliecut render-template` 用法）；
   - 升级用户个人技能 `~/.agents/skills/disu-huaxing-style/SKILL.md`，全面切换为 CollieCut 原生 `brand_frame` + `story_card`（彻底告别 `render_header.swift` 与 macOS 绑定）。

---

## 5. 分期与范围（Sizing）

这是一个**聚焦、单一子系统、零外部依赖**的中型工程（约 5–6 个独立任务），一次性完整交付即可：
1. `project-model`（`SvgTemplateBinding` + `Clip.svg_template`）+ `media-engine`（`measure_svg_text_width` + `svg_templates.rs` 内置 `cinema_frame` / `story_card` + 外部 `templates/` 加载与 XML 安全转义）。
2. `mcp-server`（`storyboard.rs` 顶层 `brand_frame` + `duration: "auto"` + `start_after_beat` + `overlays`/`shots` 模板支持 + `schemas/storyboard.schema.json` 同步与 parity 测试）。
3. `mcp-server`（MCP 工具 `list_templates` / `render_template` / `update_clip_template`）。
4. `app-egui`（CLI `templates` / `render-template` + GUI Inspector 原位模板参数编辑与缓存刷新 + 双语 `i18n`）。
5. 视觉验收（用真实 2 字 / 4 字 / 11 字歌名与 7 行序言卡生成 PNG 实测审图）+ 升级 `skills/colliecut-video-editor/SKILL.md` 与 `~/.agents/skills/disu-huaxing-style/SKILL.md`。

---

## 6. 决策归属（Decisions Made vs Left to Builder）

### 已确认的决策（用户拍板）
- 先完成 **子项目 1（参数化 SVG 品牌画框 + 序言卡模板）**，验收后再启动子项目 2（全局情绪素材库）。
- 同一套模板系统同时覆盖**全片常驻品牌画框**与**开场序言/故事卡**。
- 采用 **方案 2（Rust 参数化排版生成 SVG + 外部 `.svg` 模板扩展 + GUI 原位改字重渲）**。

### 审阅后由我直接收敛的工程决策（供审阅确认）
- **轨道分层（Option A）**：`brand_frame` 预留其时间区间内的 `V2` 轨道，区间内所有 `beat.title` 与中场 `story_card`/角标自动溢出到 `V3+`（位于画框之上），避免被 `resolve_overlaps` 截断或被画框遮住。
- **多画幅保护**：`cinema_frame` 与 `story_card(cinema_scrim)` 明确要求竖屏画布（`9:16` / `4:5`），横屏/方图快速报错防畸变；`story_card(paper_prologue)` 自适应任意画幅（含 `16:9` / `1:1`）。
- **MCP 与 CLI `--watch` 职责分离**：MCP `update_clip_template` 严格遵循现有 MCP 内存原子修改 + 实时 GUI `Seek` 约定（不隐式改写磁盘 `.ccut.json`），同时补齐 `add_template_clip`（支持非分镜会话直接插入可编辑模板 Clip）；CLI `colliecut patch`（`surgical.rs`）同步支持 `template_preset`/`template_params` 驱动 `--watch` 预览。
- **外部模板清单规范与保留 ID**：`<id>.json` 采用显式 `params` 类型数组 + 扁平 `presets` 默认值覆写，不支持复杂 AST 条件语法；内置 ID（`cinema_frame`、`story_card`）为保留名，防止外部文件误覆盖。
- **一期 GUI 保持聚焦**：GUI 聚焦 Inspector 原位改字/换主题重渲，不在一期另建独立“插入模板弹窗”。
- 印章文字 `seal_text` 100% 参数化、开源默认模板不硬编码个人品牌名；`disu-huaxing-style` Skill 通过参数传入 `"低速滑行"` 复用同一套引擎。
- 使用 `resvg`/`usvg` 真实字形整形测量 `[Title + Gap + Seal]` 宽度，确保任意长度中英文标题与印章像素级居中且跨平台一致。
- 顶层 `brand_frame` 默认 `duration: "auto"` 且支持 `start_after_beat`（1-based），彻底消除手算 `V2` 总时长。

### 留给实现者（Builder）自行决定的细节
- `cinema_frame` 中 4:3 / 1:1 `window_aspect` 的精确上下留白比例（`16:9` 严格锚定 `1080×1920` 下的 `y = 656..1264`）。
- `story_card` 单行超长文本自动折行的具体中文/英文断行点细节。
- Inspector 模板编辑表单的 egui 间距、折叠状态与防抖交互细节。
