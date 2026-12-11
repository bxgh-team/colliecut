# CollieCut 全局情绪素材库与素材级记忆系统设计文档（Global Asset Library & Asset Memory）

- **日期**：2026-12-11
- **状态**：待用户终审（Ready for Approval — 已完成独立盲审并收敛全部工程边界）
- **适用范围**：CollieCut（`crates/media-analyzer`, `crates/mcp-server`, `crates/app-egui`, `schemas/`, `skills/`）

---

## 1. 背景与目标（Intent & Why）

随着创作者持续产出系列化 MV（如「低速滑行」系列），工作流已经从“每首歌临时现找素材”演进为**“沉淀可复用情绪素材库 + 跨项目按情绪调用”**（例如已手工积累的《禅意素材库》《怪诞文艺素材库》）。当前 CollieCut 仅管理单工程 `media/`，带来 4 个实际痛点：

1. **跨项目找素材低效**：已有几十段精选镜头分散在本地目录里，做新歌时无法在 CollieCut 内按中文情绪/意象（如“黑白”“竹林”“雨夜”“舞踏”）+ 横竖屏/时长组合检索，也无法直接供 AI Agent 搜库配镜。
2. **重复画水印与重复找入出点**：同一段带角标水印的素材在多个 MV 里复用时，每次都要重画 `delogos` 坐标；长电影片段好不容易找到的精彩高潮区间（如 `16.0..24.0s`）无法沉淀记忆。
3. **默认目录不跨平台、不可自定义**：此前项目与素材默认写死在 macOS `~/Movies/CollieCut`，在 Windows（`%USERPROFILE%\Videos\CollieCut` 路径格式）及自定义大容量外置盘/素材盘场景下不友好，且用户需要“不指定路径时自动走默认素材库路径，并允许自定义默认路径”。
4. **重复拷贝浪费磁盘**：每首歌往各自 `media/` 复制几十 MB 原素材会迅速撑爆磁盘。

本设计的目标是：**基于 CollieCut 已有 SQLite FTS5 + 本地离线 `scene_tags`，打造零拷贝、跨平台（macOS / Windows / Linux 原生路径）、支持用户自定义默认路径的全局情绪素材库，并以快速内容指纹沉淀素材级「标签/笔记 + Delogo 去水印坐标 + 精选片段区间」记忆。**

---

## 2. 目标、非目标与反目标（Goals / Non-Goals / Anti-Goals）

### Goals（必须达成）
- **跨平台默认素材库路径 + 用户可自定义**：
  - 操作系统默认路径：
    - **macOS**：`~/Movies/CollieCut/Library`
    - **Windows**：`%USERPROFILE%\Videos\CollieCut\Library`（使用原生 `PathBuf` 拼接与 Windows `\` / 盘符 / `\\?\` 前缀兼容，不硬编码 `/`）
    - **Linux**：`$XDG_VIDEOS_DIR/CollieCut/Library` 或 `~/Videos/CollieCut/Library`
  - 用户可通过 CLI / MCP / GUI 自由修改默认路径并持久化保存；所有素材库操作（`scan`、`add`、拉取下载等）**在未指定路径时自动回退到当前有效默认路径**。
- **零拷贝多目录索引**：支持注册任意多个本地目录（如 `禅意素材库`、`怪诞文艺素材库`、`D:\Footage\Zen`），绝不搬动或复制用户原素材文件；支持基于 `path|len|mtime` 的增量秒扫。
- **路径无关的内容指纹记忆（Asset Memory）**：基于「文件大小 + 头部 64KB + 尾部 64KB」的极速内容哈希（`fast_content_hash`，2GB 视频 < 0.2ms）绑定 `delogos[]`、精选区间 `ranges[]`、情绪标签与笔记。即便素材被移动、重命名或拷贝进其他 MV 的 `media/` 目录，依然能精准识别并自动命中记忆。
- **Storyboard 2.0 自动继承 Delogo & `library://` 引用**：`shots[].path` 支持直接引用绝对路径或 `library://<文件名或查询>`；当 shot 未显式写 `delogo`/`delogos` 且未设 `inherit_delogo: false` 时，**默认自动继承该素材已记忆的 `delogos[]`** 并在编译报告中透明披露。
- **CLI / MCP / GUI 全打通**：CLI `colliecut library ...`、MCP 5 个素材库工具、GUI 左侧 Media Bin `Project | Library` 切换页（含更改默认路径、搜库、一键零拷贝引入工程）以及右侧 Inspector Delogo 区「记住水印到素材库」按钮。

### Non-Goals（明确不做）
- **不做云端同步、多机团队 DAM 或私有拷贝式转码入库**。
- **不引入向量数据库、后台常驻文件系统监听进程（FSEvents/inotify）或任何新外部 Cargo 依赖**（严格复用现有 `rusqlite`、`media-engine`、`media-analyzer`、`serde`、`egui`）。
- **编译分镜时不隐式静默写库**：Delogo/标签/片段记忆仅由显式动作写入（CLI `library remember`、MCP `library_remember` 或 GUI 点击「记住水印到素材库」），避免试错中的临时水印框污染全局库。

### Anti-Goals（坚决避免）
- **外置硬盘断开时绝不销毁用户记忆**：扫描发现文件暂时不存在时，仅将索引项标记 `missing = 1` 并保留 `asset_memory` 表记录，绝不级联删除用户辛苦标过的 Delogo 与精选片段。
- **绝不对整部数 GB 视频做全文件哈希**：必须使用头尾采样 + 大小快速内容指纹，避免扫描大目录卡死。
- **绝不在 Windows 路径下出现拼接错误或 UNC/盘符截断**：统一用 `PathBuf` + `project_model::strip_verbatim_prefix` 处理 Windows 路径与 `~/` 展开。

---

## 3. 默认路径解析与自定义规范（Default Library Path Contract）

### 3.1 路径解析优先级（统一单一事实来源）
所有需要“默认素材库目录”的操作，均调用统一的 `resolve_effective_library_dir(store)`：
1. **操作显式传入路径**（如 `colliecut library scan /path/to/dir`）——最高优先；
2. **环境变量覆写**：`COLLIECUT_LIBRARY_DIR`（非空时生效，便于测试/自动化与高级用户）；
3. **用户自定义默认路径**：持久化在 SQLite `library_settings` 表中（`key = "default_library_dir"`），支持 CLI / MCP / GUI 修改与重置；
4. **跨平台系统默认路径**：
   - macOS：`~/Movies/CollieCut/Library`
   - Windows：`%USERPROFILE%\Videos\CollieCut\Library`（若 `USERPROFILE` 缺失回退 `HOMEDRIVE + HOMEPATH` 或 `HOME`）
   - Linux：`$XDG_VIDEOS_DIR/CollieCut/Library`（若已设且非空），否则 `~/Videos/CollieCut/Library`。

### 3.2 未指定路径时的默认回退与根目录联动规则
- `colliecut library config`：无参数打印当前生效默认路径、来源（`env` / `custom` / `os_default`）及已注册根目录列表；传 `--default-dir <DIR>` 校验/规范化路径、持久化写入 `library_settings`，并**自动将新默认目录加入 `library_roots`**（保留已有其他根目录，确保用户在 GUI 点「更改默认路径」再点「刷新扫描」立刻扫到新目录）；传 `--reset-default` 恢复系统默认。
- `colliecut library add`（不传目录）：将当前有效默认路径注册为素材库根目录（若目录尚不存在则自动创建）。
- `colliecut library scan`（不传目录）：扫描所有已注册根目录；若尚未注册任何根目录，自动注册并扫描当前有效默认路径。若显式传 `colliecut library scan <DIR>` 且 `<DIR>` 尚未被任何根目录覆盖，自动注册为根目录再扫描。
- **嵌套/重叠根目录处理（防级联误删）**：
  - 若新增目录已位于某个已注册父根目录下，直接复用该父根目录（返回已有 root，不重复建子根）；
  - 若新增目录是已有子根目录的父目录，自动将子根目录下的 `library_items` 迁移挂载到新父根目录后再移除冗余子根（`asset_memory` 独立按 `content_hash` 存储，绝不受影响）。
- **下载目录统一默认回退 + 下载即入库**：
  - CLI `colliecut search-media`（未传 `--download-dir` 时）、GUI Media Bin URL 下载、以及 MCP `download_media`（未显式指定 `output_dir` 且测试未覆写 `cache_dir` 时），统一默认下载到 `<effective_default_library_dir>/downloads`（不再散落到临时目录或当前工作目录），并在下载完成后自动对新文件做单文件快速入库（best-effort，不阻断下载结果）。

---

## 4. 详细设计

### 4.1 快速内容指纹（`crates/media-analyzer/src/cache.rs`）

在已有 `file_fingerprint_hash(path)`（`path|len|mtime`，用于快速增量扫描判断）旁边，新增**路径无关的快速内容指纹**：

```rust
/// Computes a path-independent 128-bit FNV-1a hex content fingerprint from file length,
/// the first 64 KiB, and the last 64 KiB of `path` (reads full file if <= 128 KiB).
pub fn fast_content_hash(path: &Path) -> Result<String, std::io::Error>
```

- 仅读取最多 `128 KiB` 字节 + 64-bit 文件长度（对 2GB MP4 耗时 < 0.2ms）；
- 将同一文件移动、改名或拷贝到另一个项目目录后，`fast_content_hash` 保持 100% 一致，从而无感命中已保存的 `delogos[]`、`ranges[]`、`mood_tags` 与 `notes`。

---

### 4.2 本地 SQLite 资产库与记忆引擎（`crates/mcp-server/src/library.rs`）

新建独立数据库 `CollieCut/asset_library.sqlite`（与 `media_notes.sqlite` 位于同一 OS 应用数据目录，**与现有 `media_notes.sqlite` 保持严格解耦互不干扰**，支持 `COLLIECUT_LIBRARY_DB` 环境变量覆写便于测试隔离），启用 WAL 模式，复用已有 `rusqlite` FTS5 + 中文子串 `LIKE` 回退检索模式。

#### `remember` 字段更新语义（零意外覆盖）
当同一 `content_hash` 已有 `asset_memory` 记录时：
- **未传入的字段（`None`）**：严格保留原值（例如 GUI 点「记住水印到素材库」绝不会清空已有 `mood_tags`、`notes` 或 `ranges`）；
- **`delogos`**：传入时整体替换当前水印列表（`clear_delogos: true` 清空为 `[]`）；
- **`notes`**：传入时替换笔记（传 `""` 清空）；
- **`tags`**：默认**合并去重追加**（忽略大小写去重、保留原有顺序），支持 `replace_tags: true` 整体替换或 `clear_tags: true` 清空；
- **`ranges`**：默认**按区间 upsert 追加**（`[start, end]` 误差 `< 0.05s` 视为同区间并更新 `label/mood`），支持 `replace_ranges: true` 整体替换或 `clear_ranges: true` 清空。

#### 数据表结构
1. **`library_settings`**：`(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)`
   - 存 `default_library_dir` 等全局配置。
2. **`library_roots`**：`(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, label TEXT NOT NULL, added_at INTEGER NOT NULL)`
   - 存储用户注册的零拷贝素材目录（如 `禅意素材库`、`怪诞文艺素材库`、`D:\Footage\Zen`）。
3. **`asset_memory`**（路径无关的永久记忆表，主键为 `content_hash`）：
   - `content_hash TEXT PRIMARY KEY`
   - `delogos_json TEXT NOT NULL`（`Vec<DelogoRegion>`，最多 4 个）
   - `ranges_json TEXT NOT NULL`（`Vec<LibraryClipRange>`：`{ start: f64, end: f64, label: String, mood?: String }`）
   - `mood_tags_json TEXT NOT NULL`（`Vec<String>`，用户/AI 策划的情绪与意象标签）
   - `notes TEXT NOT NULL`（详细画面/运镜/氛围描述）
   - `updated_at INTEGER NOT NULL`
4. **`library_items`**（磁盘文件索引表）：
   - `id INTEGER PRIMARY KEY`
   - `path TEXT UNIQUE NOT NULL`
   - `root_id INTEGER NOT NULL REFERENCES library_roots(id) ON DELETE CASCADE`
   - `root_label TEXT NOT NULL`
   - `content_hash TEXT NOT NULL`
   - `file_key TEXT NOT NULL`（`file_fingerprint_hash(path)`，用于增量扫描跳过未改文件）
   - `name TEXT NOT NULL`
   - `media_kind TEXT NOT NULL`（`"video" | "image" | "audio"`）
   - `width INTEGER NOT NULL`, `height INTEGER NOT NULL`
   - `duration_us INTEGER NOT NULL`, `fps REAL NOT NULL`
   - `orientation TEXT NOT NULL`（`"landscape" | "portrait" | "square"`）
   - `auto_tags_json TEXT NOT NULL`（文件名/目录名分词 + `scene_tags` 离线视觉标签）
   - `searchable_text TEXT NOT NULL`（合并 `name` + `root_label` + `auto_tags` + 关联 `asset_memory.mood_tags` + `asset_memory.notes` + `ranges` 标签，供 FTS5 与中文 `LIKE` 统一高速检索）
   - `missing INTEGER NOT NULL DEFAULT 0`
   - `indexed_at INTEGER NOT NULL`
5. **`library_items_fts`**：FTS5 外部内容虚表（`content='library_items'`, `content_rowid='id'`），配合 `INSERT / UPDATE / DELETE` 触发器保持同步，中文查询走安全转义 `LIKE` 回退（沿用 `notes.rs` 成熟机制）。

#### 扫描与增量更新策略
- 递归深度上限 8 层；自动跳过以 `.` 开头的隐藏目录与已知构建/缓存目录（`publish`, `.superpowers`, `node_modules`, `target`）。
- 仅索引支持的媒体扩展名（视频 `mp4/mov/mkv/webm/m4v/avi/mxf`，图片 `jpg/jpeg/png/webp/svg/svgz`，音频 `wav/mp3/m4a/aac/flac/ogg`）。
- 若磁盘文件 `file_key` 与库中一致且 `missing == 0`，**直接跳过探测与视觉打标**（千条素材增量复扫毫秒级完成）；若文件已改或新增，则计算 `fast_content_hash` + `probe_media` + 文件/目录双语词条提取 +（默认非 `--fast` 模式对视频/图片跑离线 `media_analyzer::tag_media_file`），并同步合入该 `content_hash` 已有 `asset_memory` 到 `searchable_text`！
- 当用户通过 `remember` 更新某个 `content_hash` 的标签/笔记/区间/水印时，自动同步刷新 `library_items` 中所有匹配该 `content_hash` 行的 `searchable_text`（从而 FTS5 立刻能搜到新打的情绪标签！）。
- 若某已注册根目录下的某个旧文件在磁盘上消失，仅设 `missing = 1`（默认搜索过滤掉 `missing = 1`），且**不删除 `asset_memory`**；目录重新挂载复扫后自动恢复 `missing = 0`。

---

### 4.3 Storyboard 2.0 集成（`crates/mcp-server/src/storyboard.rs` & `schemas/storyboard.schema.json`）

1. **`library://` 零拷贝路径解析**：
   - `shots[].path` 支持 `"library://<ref>"`（例如 `"library://05_竹叶水滴微距慢镜.mp4"` 或 `"library://竹叶水滴"`）：
     - 先精确匹配 `library_items.name`（忽略大小写），再匹配相对路径后缀，最后走 `search(ref, limit=5)`；
     - 唯一命中则返回其真实本地绝对路径（零拷贝直接引用）；0 命中报错；多条歧义命中返回候选列表提示精确化。
2. **默认自动继承已记忆 `delogos`（可单镜头关闭）**：
   - `StoryboardShot` 新增 `#[serde(default = "default_true")] pub inherit_delogo: bool`；
   - 编译某镜头时，若 `shot.delogo.is_none() && shot.delogos.is_empty() && shot.inherit_delogo`：
     - 打开默认 `AssetLibraryStore`（若数据库不存在或只读失败则优雅跳过，绝不阻断普通离线编译！），用 `fast_content_hash(&media_path)` 查询 `asset_memory.delogos`；
     - 若命中非空 `delogos`，自动应用到该镜头（上限 4 区域），并在 `compile_report.warnings` 中记录 `"beat #N shot #M inherited K delogo region(s) from asset library"`，保证透明可追踪！
   - 若 shot 显式写了 `delogo` 或 `delogos`，始终以分镜显式声明为准。

---

### 4.4 CLI / MCP / GUI 三端打通

1. **CLI（`crates/app-egui/src/agent_cli.rs` & `main.rs`）**：
   新增 `CliCommand::Library { action: LibraryCommand }` 子命令族：
   - `colliecut library config [--default-dir <DIR>] [--reset-default]`
   - `colliecut library add [<DIR>] [--label <NAME>]`（不传 `<DIR>` 自动使用有效默认目录）
   - `colliecut library remove <DIR>`
   - `colliecut library roots`（列出所有已注册根目录 + 当前默认目录）
   - `colliecut library scan [<DIR>] [--fast]`（不传 `<DIR>` 扫描全部根目录；为空时自动注册并扫描有效默认目录）
   - `colliecut library search [<QUERY>] [--orientation landscape|portrait|square] [--kind video|image|audio] [--tag <TAG>] [--min-dur <SEC>] [--max-dur <SEC>] [--has-delogo] [--limit N]`
   - `colliecut library remember <FILE> [--tags <CSV>] [--replace-tags] [--clear-tags] [--notes <TEXT>] [--delogos <JSON>] [--clear-delogos] [--range <START:END[:LABEL]>]... [--replace-ranges] [--clear-ranges]`

2. **MCP 工具（`crates/mcp-server/src/tools/`，68 → 73 工具 + `add_clip` 增强）**：
   - `library_config` (`{ default_dir?, reset_default? }`)
   - `library_add_root` (`{ path?, label? }`)
   - `library_scan` (`{ path?, fast? }`)
   - `library_search` (`{ query?, orientation?, kind?, tag?, min_duration?, max_duration?, has_delogo?, limit? }`) — 返回匹配素材路径、方向、分辨率、时长、标签、笔记、已存 `delogos` 与精选 `ranges`
   - `library_remember` (`{ path, tags?, replace_tags?, clear_tags?, notes?, delogos?, clear_delogos?, ranges?, replace_ranges?, clear_ranges? }`) — 供 AI Agent 看完接触表后沉淀情绪标签、去水印坐标与精选入出点
   - `add_clip` 同步新增可选参数 `inherit_delogo?: bool`（默认 `true`）：通过 MCP 放置视频/图片素材到时间线时，同样按 `fast_content_hash` 自动继承已记忆的 `delogos`（单步 Undo 内完成），与 `storyboard.json` 行为完全一致。

3. **GUI 轻量集成（`crates/app-egui/src/ui/media_bin.rs`, `inspector.rs`, `state.rs`, `main.rs`）**：
   - **Media Bin 顶部分段切换：`Project / 当前工程` | `Library / 素材库`**：
     - 切到 `Library` 时展示：
       - 当前默认素材库路径栏 + **「更改默认路径」**（调用跨平台原生目录选择器并自动注册扫描新路径）+ **「+ 添加目录」** + **「刷新扫描」**（走现有 `BgUtilityJob` 后台线程，绝不阻塞 60fps GUI）；
       - 搜索框 + 方向筛选芯片（`All` / `16:9` / `9:16`）+「仅有水印记忆」过滤；
       - 卡片列表展示文件名、所属库标签、分辨率/时长、情绪标签、`Delogo` / `Ranges` 徽章，点 **「+ 引入工程」** 零拷贝按路径导入当前工程。
   - **GUI 时间线统一自动继承 Delogo**：无论素材是从 `Library` 引入还是从 Finder/Explorer 导入，在 GUI 中把素材加入时间线（`append_asset_to_timeline` 或拖拽落轨 `insert_asset_on_track`）时，均实时按 `fast_content_hash` 查询 `asset_library.sqlite`——若命中已记忆 `delogos`，在**同一次原子 Undo 步骤**中自动附带水印区域，无需维护额外会话缓存，也不改 `project-model` 结构。
   - **Inspector Delogo 区新增「记住水印到素材库」按钮**：
     - 选中视频/图片 Clip 且存在至少 1 个激活的 Delogo 区域时，点击按钮立即将 `fx.all_delogos()` 存入该素材 `content_hash` 对应的 `asset_memory`，状态栏弹出双语成功提示。

4. **Skill 更新**：
   - 在 `skills/colliecut-video-editor/SKILL.md` 补充全局情绪素材库工作流（`library_search` 配镜、`library_remember` 沉淀水印与精选片段、`inherit_delogo` 默认继承）。

---

## 5. 决策归属（Decisions Made vs Left to Builder）

### 已确认的决策（用户拍板）
- 采用 **方案 2（零拷贝本地 SQLite 资产库 + 快速内容指纹记忆）**。
- 提供 **跨平台操作系统默认素材库路径**（严格兼容 Windows 路径格式 `%USERPROFILE%\Videos\CollieCut\Library`、macOS `~/Movies/CollieCut/Library`、Linux `~/Videos/CollieCut/Library`），并**允许用户自定义默认路径**；操作未指定路径时一律从当前有效默认路径存取。
- `storyboard.json` 引用已记忆 `delogos` 的素材时**默认自动继承**（支持单镜头 `"inherit_delogo": false` 关闭）。

### 审阅后由我直接收敛的工程决策（供审阅确认）
- **`remember` 更新语义**：未传字段保留原值；`delogos`/`notes` 替换；`tags`/`ranges` 默认合并去重追加，并提供 `replace_tags`/`clear_tags`/`replace_ranges`/`clear_ranges`/`clear_delogos` 显式开关。
- **Delogo 自动继承全入口一致**：不仅 `storyboard.json` 默认继承，GUI 任何加入时间线操作（`Library` 引入或 Finder 导入）及 MCP `add_clip`（默认 `inherit_delogo: true`）均按 `fast_content_hash` 自动带入并在同一原子 Undo 步骤提交。
- **与 `media_notes.sqlite` 严格解耦**：新建独立 `asset_library.sqlite`，零风险、不改动现有单工程笔记库逻辑。
- **根目录与嵌套保护**：修改默认路径自动加入 `library_roots`；显式 `scan <DIR>` 自动注册；子目录落在已有父根下时直接复用，新增父根覆盖旧子根时无损迁移 `library_items`（`asset_memory` 永不受删根影响）。
- **下载目录统一收敛**：CLI `search-media`、GUI URL 下载、MCP `download_media` 在未显式指定目录时统一落到 `<effective_default_library_dir>/downloads` 并自动做快速单文件入库。

### 留给实现者（Builder）自行决定的细节
- `library_items` 列表在 GUI Media Bin 里的分页/最大显示条数（建议默认展示前 100 条匹配结果）与卡片配色细节。
- 文件名/目录名中文分词的标点分隔符集合（`_`, `-`, `/`, `\`, 空格, `·`, `（）` 等）。
- 后台扫描进度在状态栏里的具体中英文提示文案。
