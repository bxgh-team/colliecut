# CollieCut 原生双行风格化字幕（海报 / 拼音 / 双语字幕）设计规格

- **日期**：2026-12-27
- **版本目标**：CollieCut `v0.11+`
- **状态**：已确认，进入实施
- **适用范围**：`crates/project-model`、`crates/gpu-compositor`、`crates/timeline-engine`、`crates/media-engine`、`crates/mcp-server`、`crates/app-egui`、`schemas/storyboard.schema.json`、`skills/`

---

## 1. 背景与实战痛点

在《耳石症（京韵摇滚版）》MV 制作中，创作者需要将全片歌词做成 1964 年复古宣传画海报风格（上行朱红刀隶体宽距汉字 + 下行墨绿全大写衬线体拼音；副歌落入 16:9 画面底部的米黄纸条，主歌落入 16:9 画框下方暖米纸区），且全片字幕保持为原生可编辑字幕。现有 `v0.10.4` 暴露出 5 个底层断点：

1. 单条 `TextStyle` 不支持双字体/双色双行结构，被迫用双轨 `T1+T2` + `link_id` 拼接，Clip 数量翻倍。
2. 左侧「字幕面板」单句调时（`nudge_subtitle_timing`、`set_subtitle_start_to_playhead`、`set_subtitle_end_to_playhead`）未走 `linked_clip_ids`，双轨方案一调即错位。
3. `gpu-compositor/src/font.rs` 硬编码 `shadow_alpha = 0.55` 黑影，缺少 `letter_spacing`、`stroke`、`bg_band`、以及词组级 `SplitColumns` 自动居中对齐。
4. `storyboard.json` 的 `subtitles` 不支持预设、副行、离线拼音、长句缩放与分区样式覆盖（`zones`），且相对字体路径未按 `base_dir` 解析。
5. `story_card` 的 `cinema_scrim`（位于 `crates/media-engine/src/svg_templates.rs`）上下留白强制涂黑，在搭配暖米纸 `brand_frame` 时会遮盖上下画框。

---

## 2. 第一性原理架构决策

**选定方案：单 Clip 原生双行复合 `TextStyle`（严禁固化双轨 `link_id` 临时方案）。**

- **原子时间同步**：拖拽、裁边、切分、字幕面板 `[ / ]` 微调、整体偏移、Undo/Redo 对主行、副行与底带天然 100% 同步。
- **单一光栅上下文**：`gpu-compositor/src/font.rs` 可实测主副词组像素宽度，实现误差 `< 1px` 的分栏居中对齐与统一安全宽缩放。
- **通用性**：一套模型同时解锁中文+拼音海报字幕、中英双语电影字幕、日文+中文歌词字幕。
- **向后兼容**：全部新增字段使用 `#[serde(default)]`，`shadow_opacity` 默认保持 `0.55`，历史 `.ccut.json` 像素输出零变化。

---

## 3. 核心设计细则（含代码核查补充）

### 3.1 `crates/project-model`
1. **`TextStyle` 扩展（`src/model.rs`）**：
   - `TextLayoutMode { Centered, SplitColumns }`（默认 `Centered`）
   - `TextBgBandMode { FullWidth, Pill }`（默认 `FullWidth`）
   - `TextSubLine { text, font_name, bold, size(28.0), color(WHITE), letter_spacing(0.0), gap(16.0), manual_override(false) }`
   - `TextBgBand { color, mode, pad_y(16.0), fixed_y_range: Option<(f32, f32)> }`
   - `TextStyle` 新增字段：`letter_spacing: f32 (0.0)`、`shadow_opacity: f32 (0.55)`、`stroke_color: Option<Rgba>`、`stroke_width: f32 (0.0)`、`layout: TextLayoutMode`、`column_separator: String ("，")`、`column_gap: f32 (72.0)`、`sub_line: Option<TextSubLine>`、`bg_band: Option<TextBgBand>`、`style_preset: Option<String>`。
   - 内置字幕样式预设（`SubtitleStylePreset`）：`default`、`retro_poster_1964`、`bilingual_cinema`、`editorial_minimal`。提供 `apply_style_from(&mut self, template: &TextStyle)` 方法，复制样式字段并保留目标 Clip 自身的 `text`、`sub_line.text` 与 `sub_line.manual_override`。
2. **`UserPresetPayload::Text` 同步扩展（`src/user_presets.rs`）**：
   - 序列化/应用用户自定义文本预设时完整保存新排版字段与副行样式（不含 `sub_line.text` / `manual_override`），向后兼容旧 `~/.colliecut/presets.json`。
3. **离线纯 Rust 拼音引擎（`src/pinyin.rs`）**：
   - 引入 MIT 纯 Rust `pinyin` crate（刷新本地 `vendor/` 镜像，同步更新 `THIRD_PARTY_LICENSES.md`）。
   - 最长前缀多音词组匹配（内置歌词/口语常用词表 + 项目/参数级 `overrides`），回退单字拼音。
   - 支持输出格式：`PinyinCase::Upper`（全大写空格分隔）、`PinyinCase::Lower`、`PinyinCase::ToneMark`（声调符号），以及 `split_by_clause` 按主行 `|` / `，` / `,` 插入 `|` 分栏标记。

### 3.2 `crates/gpu-compositor/src/font.rs`
1. **字体回退链**：`resolve_primary_font` 支持逗号分隔的字体候选链（如 `"Alimama DaoLiTi, Baoli SC, LiSu, Songti SC"`），逐个尝试后回退系统默认 CJK 字体；主行与副行共享 `family_fonts` 缓存。
2. **平印与投影**：`shadow_alpha = style.shadow_opacity.clamp(0.0, 1.0) * fg_alpha`；当 `shadow_opacity <= 1e-4` 时跳过 3×3 模糊遍历，零黑边残留。
3. **字距与描边**：`measure_line_glyphs` 计入 `letter_spacing * eff_scale`；当 `stroke_color.is_some() && stroke_width > 0.0` 时对字形掩膜执行圆形膨胀描边。
4. **双行布局与 `SplitColumns`**：
   - 横排模式下，`style.y` 为「主行 + `sub_line.gap` + 副行」整体块的垂直中心。
   - 主行与副行各自受 90% 安全宽保护。
   - `SplitColumns`：主行优先按 `|`、否则按 `column_separator`（及中英文逗号）拆为 `M` 列；副行优先按 `|` 拆为 `K` 列（若无 `|` 则按多空格拆列）。当 `M == K && M >= 2` 时，逐列计算 `col_w[i] = max(main_w[i], sub_w[i])`，整行总宽超 90% 安全宽时统一等比缩放，每列主/副词组居中对齐在 `col_cx[i]`；否则平滑退化为上下整行居中。
   - 竖排模式（`TextOrientation::Vertical`）保持现有竖排行为，安全忽略 `SplitColumns`。
5. **`bg_band` 绘制**：
   - 在字形下方先合成 `bg_band`：`FullWidth` 支持 `fixed_y_range: Some((y0, y1))` 精确填充 `[round(y0 * H), round(y1 * H))` 像素行（无 1px 漏缝），未设时按文本上下包络加 `pad_y`；`Pill` 使用 `rounded_rect_coverage` 绘制紧贴文本的圆角胶囊。
6. **`TextCacheKey` 完整化**：纳入全部新字段，杜绝脏缓存。

### 3.3 `crates/app-egui`
1. **单句调时通用 `link_id` 联动**：`state.rs` 中 `nudge_subtitle_timing`、`set_subtitle_start_to_playhead`、`set_subtitle_end_to_playhead` 使用 `p.unlocked_clip_ids(&p.linked_clip_ids(...))`，保护锁定轨道且彻底消除双轨错位 Bug。
2. **批量样式同步**：
   - 更新 `sync_text_style_to_track` / `sync_subtitle_style_to_all` 使用 `apply_style_from`（保留每条字幕的 `text`、`sub_line.text` 与 `manual_override`）。
   - 新增 `sync_text_style_to_selection`（仅应用到当前框选的多条文本 Clip）。
3. **Inspector 风格控制区**：
   - 字幕预设下拉：`默认纯文字` / `1964 复古海报（刀隶体+拼音）` / `双语电影字幕` / `绘本平印宋体`。
   - 控件：`字距`、`投影强度`、`可选描边（颜色/宽度）`、`分栏对齐开关 + 列间距`、`副行开关（副文本 + 人工锁定开关 + 字体/字号/颜色/粗体/字距/行距）`、`底色条开关（模式 FullWidth/Pill、颜色、pad_y、固定 Y 范围）`。
4. **左侧字幕面板（`subtitle_panel.rs`）**：
   - 顶部工具栏新增「生成拼音」按钮（跳过 `manual_override == true`，单步 Undo）。
   - 列表项当存在 `sub_line` 时展示紧凑副行编辑框，修改自动置 `manual_override = true` 并显示锁按钮（点击解锁重算）。
   - 双行 `.srt` 导入/导出支持（导入时支持拆分双行到 `sub_line`，导出时自动双行输出或仅主行）。

### 3.4 `crates/mcp-server`、`crates/media-engine`、`schemas/`、`skills/`
1. **`StoryboardSubtitles` 扩展（`crates/mcp-server/src/storyboard.rs`）**：
   - 新增 `preset`、`shadow_opacity`、`letter_spacing`、`stroke_color`、`stroke_width`、`layout`、`column_separator`、`column_gap`、`sub_line`、`auto_pinyin`（`enabled`、`case`、`overrides`、`split_by_clause`）、`long_line_scale`（`min_chars`、`size`、`sub_size`）、`bg_band`、`zones`（`beats` 1-based / `ranges` 秒区间，按 cue 中点匹配）。
   - 相对字体路径按 `base_dir` 解析为存在的文件路径，跨目录打开工程不丢字体。
   - 双行 `.srt` 在 `storyboard.rs` 解析时保留换行，若存在两行且未启用 `auto_pinyin`（或配合 `sub_line`）可自动拆入主行 + 副行。
2. **`patch_clip` 扩展（`crates/mcp-server/src/surgical.rs` & `tools/schema.rs`）**：
   - 支持直接 patch `text`、`sub_text`、`font`、`size`、`color`、`x`、`y`、`bold`、`shadow_opacity`、`letter_spacing`、`stroke_color`、`stroke_width`、`layout`、`column_gap`、`bg_band`、`sub_line`、`style_preset`、`manual_override`。
3. **`story_card` `cinema_scrim` 透明留白（`crates/media-engine/src/svg_templates.rs` & `storyboard.rs`）**：
   - 新增 `transparent_matte`（默认 `false` 保持旧单测与行为不变）、`scrim_gradient`（默认 `false`，开启时使用垂直渐变暗纱：上下边缘 `0.36`、中部 `0.64`）、`text_stroke`（可选描边增强亮底可读性）。
   - `storyboard.rs` 中当 `spec.brand_frame.is_some()` 且 overlay 的 `story_card` `cinema_scrim` 未显式传 `transparent_matte` 时自动注入 `transparent_matte: true`。
4. **Schema 与 Skill 文档同步**：更新 `schemas/storyboard.schema.json`、`skills/` 及本地 `~/.agents/skills/` 中的相关文档。

---

## 4. 验收标准

1. 旧 `.ccut.json` 向后兼容零回归（`shadow_opacity` 默认 `0.55`、`sub_line` 默认 `None`）。
2. GUI 时间线拖拽/裁边/切分/字幕面板微调/偏移/Undo 全流程 100% 原子同步。
3. GPU 渲染单测验证：`SplitColumns` 主副中心偏差 `< 1px`；12 字中文 + 43 字符拼音自动缩放进 90% 安全宽；`shadow_opacity = 0.0` 无黑影；`bg_band.fixed_y_range` 精准对齐无 1px 漏缝。
4. 拼音单测验证多音词（`唐长老`、`我都明了`、`睡觉`、`细嚼慢咽` 等）准确输出，且 `manual_override = true` 不被批量刷新覆盖。
5. `storyboard.json` 端到端单测验证 `preset + auto_pinyin + long_line_scale + zones(beats & ranges)` 一键编译出正确分区双行字幕，且 `brand_frame + story_card(cinema_scrim)` 自动透明留白。
6. 全工作区 `cargo test` 全部通过。
