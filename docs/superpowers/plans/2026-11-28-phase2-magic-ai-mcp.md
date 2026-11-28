# Phase 2 Implementation Plan: DeepSeek V4.1 Magic AI, Pure-Rust Beat/Quality Analysis & Built-in MCP Server

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` with TDD (RED -> GREEN -> REFACTOR) and model tiering (`inherit` for core DSP/AI/MCP/concurrency tasks; `flash` for focused reviews and self-contained modules) to preserve high architecture quality while optimizing token usage.

**Goal:** Deliver the complete V1 AI editing loop inside `CollieCut`:
1. **Pure-Rust `media-analyzer`** (video quality scoring + 1024-pt FFT spectral-flux BPM/beat/bar detector + timestamped 1–12 cell JPEG ContactSheet generator + disk hash cache).
2. **Pure-Rust `auto-planner`** (Editroom `AutoPlanner` + `LocalRecipe` + bilingual ZH/EN prompt heuristics for deterministic beat-synced rough cuts with zero API cost).
3. **Shared Tool Core + SQLite FTS5 Visual Notes + Built-in Local MCP Server (`mcp-server`)** (`127.0.0.1` Streamable HTTP JSON-RPC 2.0 + `--mcp` stdio bridge, supporting direct timeline edits for external agents and isolated Draft sessions).
4. **DeepSeek V4.1 Multimodal `magic-agent`** (`deepseek-flash` default + any OpenAI-compatible endpoint, configurable multimodal tool-result adapter + `reasoning_content` preservation + text-only graceful degradation + `@playhead`/`@selected`/`@in-out`/`@asset`/`@clip`/`@marker` mention resolver + isolated Draft execution merged as **1 atomic Undo step**).
5. **`app-egui` Magic UI & Settings** (Magic drawer with AI Agent + Fast Beat Cut tabs, `@` quick-mention chips, live step status, API Key / Base URL / Model settings + live Test Connection probe, MCP Server toggle & one-click config copy, and Media Bin FTS note search).

**Minimal New Dependencies (Vendored Once for 100% `--offline` Builds):**
- `rusqlite = { version = "0.32", features = ["bundled"] }` — portable SQLite + FTS5 with zero external DLLs on Windows/macOS/Linux.
- `ureq = { version = "2", features = ["json"] }` — lightweight blocking HTTPS client (`rustls` + `webpki-roots`) with zero async runtime bloat or OpenSSL DLL issues.
- `tiny_http = "0.12"` — lightweight local `127.0.0.1` HTTP/1.1 server for Streamable HTTP MCP.
- Pure-Rust 1024-pt radix-2 FFT and Base64 encoder written in-crate (zero extra crates!).

**Cycle-Free Dependency Graph:**
```text
project-model
  ├── media-engine
  ├── audio-engine
  ├── gpu-compositor (depends on project-model, media-engine)
  │     └── timeline-engine (depends on project-model, media-engine, gpu-compositor, audio-engine)
  ├── media-analyzer (depends on project-model, media-engine, audio-engine, gpu-compositor)
  │     └── auto-planner (depends on project-model, media-analyzer)
  ├── mcp-server (depends on project-model, media-engine, audio-engine, gpu-compositor, timeline-engine, media-analyzer, auto-planner, rusqlite, tiny_http)
  ├── magic-agent (depends on project-model, media-analyzer, auto-planner, mcp-server, ureq)
  └── app-egui (depends on all above, binary `colliecut` with `--mcp` flag)
```

---

## Task Overview & Subagent Model Allocation

| Task | Scope | Target Crates | Implementer | Reviewer |
| :--- | :--- | :--- | :--- | :--- |
| **Task 1** | Vendor `rusqlite`/`ureq`/`tiny_http` offline + build `crates/media-analyzer` (quality metrics, pure-Rust FFT beat/BPM/bar detector, disk cache, JPEG ContactSheet) | `media-analyzer` | `inherit` | `flash` |
| **Task 2** | Build `crates/auto-planner` (Editroom `AutoPlanner` + `LocalRecipe` + bilingual ZH/EN heuristic parser + `apply_decision_to_project`) | `auto-planner` | `inherit` | `flash` |
| **Task 3** | Build `crates/mcp-server` Tool Core & SQLite FTS5 `MediaNotesStore` (V1 atomic editing tools, `DraftStore`, `look_at_media` / `note_media` / `search_media` / `get_frame` / `auto_edit` / `export_video`) | `mcp-server` | `inherit` | `inherit` |
| **Task 4** | Add `crates/mcp-server` Transport Layer (`127.0.0.1` Streamable HTTP JSON-RPC 2.0 via `tiny_http` + `--mcp` stdio bridge + live vs `?draft=` semantics) | `mcp-server` | `inherit` | `flash` |
| **Task 5** | Build `crates/magic-agent` (DeepSeek V4.1 / OpenAI-compatible client, multimodal tool adapter + `reasoning_content` + text-only fallback + `probe_provider_contract`, Editroom Editor Prompt, `@` mention/time parser, Draft-isolated multi-turn agent loop, mock-HTTP E2E tests) | `magic-agent` | `inherit` | `inherit` |
| **Task 6** | Integrate Phase 2 into `crates/app-egui` (Magic drawer, Settings modal with DeepSeek/OpenAI/Qwen/Gemini/Ollama presets + Test Connection + MCP toggle, FTS media search, `--mcp` CLI flag, bilingual `zh-CN`/`en` i18n) | `app-egui` | `inherit` | `flash` |
| **Task 7** | End-to-end Phase 2 integration test (mock DeepSeek V4.1 multimodal loop + real 4K fixtures + SQLite FTS + atomic 1-step Undo + MCP HTTP/stdio), full workspace `clippy`/`test`, Release `colliecut` build & merge | workspace | `inherit` | `flash` |

---

## Task 1: Offline Vendor Setup & `crates/media-analyzer`

**Files:**
- Modify: `Cargo.toml` (add `"crates/media-analyzer"` + workspace deps `rusqlite`, `ureq`, `tiny_http`; re-run `cargo vendor` once so all builds stay 100% `--offline`)
- Create: `crates/media-analyzer/Cargo.toml`
- Create: `crates/media-analyzer/src/lib.rs`
- Create: `crates/media-analyzer/src/fft.rs` (pure-Rust radix-2 iterative 1024-pt FFT + Hann window)
- Create: `crates/media-analyzer/src/video.rs` (`ClipAnalysis`, `FrameSample`: luma, Laplacian sharpness variance, inter-frame motion, Hasler-Süsstrunk color; downscaled 160×90 gray + 48×27 RGB sampling across up to 60 samples via `VideoDecoder` / `load_image_rgba`)
- Create: `crates/media-analyzer/src/music.rs` (`MusicAnalysis`: spectral flux + low-bass flux detrending, autocorrelation tempo [70..180 BPM weighted around 120 BPM], beat grid phase alignment & onset tracking with straight-grid linear regression fit, bar-phase bass peak detection, per-beat normalized energy)
- Create: `crates/media-analyzer/src/contact_sheet.rs` (`ContactSheetResult { jpeg: Vec<u8>, width, height, times_us: Vec<Micros> }`, 1–12 frames grid up to 4 columns, crisp `ab_glyph` timestamp badges in corners, JPEG encode quality 80 via vendored `image` crate)
- Create: `crates/media-analyzer/src/cache.rs` (FNV-1a hash of `path|size|mtime` JSON cache under platform app-data dir / configurable cache dir)
- Create: `crates/media-analyzer/tests/analyzer_tests.rs`

**Tests (TDD-first):**
- Pure-Rust FFT sine wave bin accuracy & Parseval energy conservation.
- Synthetic 120 BPM & 96 BPM click/kick track PCM -> `analyze_music_pcm` recovers BPM within ±2 BPM, accurate beat count, and `bar_phase` matching the accented kick on beat 0/4/8!
- `measure_frame` distinguishes sharp checkerboard vs blurred frame, bright vs dark, colorful vs gray, and static vs moving frames.
- `analyze_clip` & `make_contact_sheet` on `target/test-fixtures/4k_h264_30.mp4` + generated PNG produce valid JPEG bytes (`0xFF 0xD8`) and monotonically increasing timestamps; disk cache hit returns identical result.

---

## Task 2: `crates/auto-planner` (Editroom `AutoPlanner` + `LocalRecipe`)

**Files:**
- Modify: `Cargo.toml` (add `"crates/auto-planner"`)
- Create: `crates/auto-planner/Cargo.toml`
- Create: `crates/auto-planner/src/lib.rs`
- Create: `crates/auto-planner/src/recipe.rs` (`LocalRecipe`, `Pace`, `MusicPref`, `FramePref`, bilingual ZH/EN heuristic parser `parse_recipe(request, project)` handling duration `"15s"/"20秒"`, pace `"fast"/"快节奏"/"calm"/"舒缓"`, looks `"Warm film"/"暖色胶片"/"黑白"/"Mono"`, aspect `"竖屏"/"9:16"/"vertical"/"square"`, `"加音乐"/"无音乐"`, `"所有素材"/"every clip"`, `"标题"/"title \"...\""`, speed `"2x"/"慢动作"`, and named assets)
- Create: `crates/auto-planner/src/planner.rs` (`EditDecision`, `PlannedShot`, `PlannedMusic`, `AutoPlanner::decide(project, clips, music, recipe)`: percentile-normalized quality scorer, chronological capture-order sorting, round-robin non-repeating shot picking, beat/bar-aligned shot lengths, energy-lift bar entry for music, exposure matching `log2(0.45 / luma) * 0.5`, 4-bar phrase dissolves, audio ducking `-16 dB` under music)
- Create: `crates/auto-planner/src/apply.rs` (`apply_decision_to_project(project, decision)` applying aspect preset, V1 shots + linked A1 audio + music track + exposure/look grade + dissolves + title clip cleanly into a `Project` using `i64` microseconds)
- Create: `crates/auto-planner/tests/planner_tests.rs`

**Tests (TDD-first):**
- Bilingual ZH/EN `parse_recipe` tests (`"做个15秒快节奏竖屏卡点视频，用暖色胶片，加标题「夏日海边」"`, `"make a calm 20s Mono montage using every clip"`).
- `AutoPlanner::decide` without music produces round-robin non-adjacent shots from multiple clips with highest-sharpness windows selected.
- `AutoPlanner::decide` with synthetic 120 BPM `MusicAnalysis` lands cuts on exact beat grid, starts music on energy-lift bar, sets `-16 dB` on clip audio, and adds phrase-boundary dissolves.
- `apply_decision_to_project` builds a valid gap-free `Project` with linked V+A, music fade-out, title, and look.

---

## Task 3: `crates/mcp-server` Tool Core, SQLite FTS5 `MediaNotesStore` & Draft Sessions

**Files:**
- Modify: `Cargo.toml` (add `"crates/mcp-server"`)
- Create: `crates/mcp-server/Cargo.toml`
- Create: `crates/mcp-server/src/lib.rs`
- Create: `crates/mcp-server/src/notes.rs` (`MediaNotesStore`: SQLite + FTS5 table `media_notes(file_key UNIQUE, path, name, notes, updated_at)` + `media_notes_fts` virtual table; file key hashed from `path|size|mtime`; `upsert_note`, `get_note`, `search_notes(query) -> Vec<NoteHit>` supporting both FTS5 MATCH and CJK substring fallback `LIKE` so Chinese queries work reliably!)
- Create: `crates/mcp-server/src/draft.rs` (`DraftStore`: manages named `?draft=<token>` isolated `ProjectHistory` sessions + `begin_draft` / `commit_draft` / `discard_draft`)
- Create: `crates/mcp-server/src/tools.rs` (`ToolHost` trait or `SharedProjectHost` wrapping `Arc<Mutex<HostState>>` + `ToolContent` [`Text(String)` | `ImageJpeg { base64, mime_type }`] + `ToolResult`, implementing V1 atomic tool catalog):
  - Read/Inspect: `get_project`, `list_media`, `search_media`, `analyze_media`, `look_at_media`, `note_media`, `get_frame`, `list_looks`
  - Timeline Editing: `import_media`, `add_clip`, `add_title`, `add_solid`, `move_clip`, `trim_clip`, `split_clip`, `delete_clips`, `detach_audio`, `set_speed`, `set_transform`, `set_grade`, `set_audio`, `set_transition`, `add_track`, `set_sequence`, `set_marker`, `set_in_out`, `history`, `auto_edit`, `export_video`
  - Every tool schema exposed as both MCP JSON Schema (`tool_definitions_mcp()`) and OpenAI Function Calling JSON Schema (`tool_definitions_openai()`) from ONE single source of truth!
- Create: `crates/mcp-server/tests/tools_and_notes_tests.rs`

**Tests (TDD-first):**
- SQLite FTS5 `MediaNotesStore` upsert, hash-key invalidation when file changes, English FTS5 search AND Chinese CJK substring search (`"海边 夕阳"`).
- All core editing tools (`add_clip`, `split_clip`, `trim_clip`, `move_clip`, `delete_clips` with ripple, `set_grade`, `set_transform`, `set_speed`, `add_title`, `set_transition`, `history(undo/redo)`, `auto_edit`) executed against both live timeline and isolated Draft session (verifying Draft changes do NOT leak into live timeline until `commit_draft`, where they become exactly 1 Undo step!).
- `look_at_media` returns base64 JPEG contact sheet + timestamps; `get_frame` renders actual frame via headless `GpuCompositor` and returns base64 JPEG!

---

## Task 4: `crates/mcp-server` Transport Layer (Streamable HTTP + `--mcp` Stdio Bridge)

**Files:**
- Create: `crates/mcp-server/src/protocol.rs` (MCP JSON-RPC 2.0 handler: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call` returning MCP `content: [{type:"text",...}, {type:"image", data, mimeType:"image/jpeg"}]`, proper JSON-RPC error codes, plus `begin_draft`/`commit_draft`/`discard_draft` tools for external clients and `?draft=<token>` query param routing)
- Create: `crates/mcp-server/src/http.rs` (`McpHttpServer`: binds `127.0.0.1:<port>` (default `17865`, or `0` for ephemeral test port) using `tiny_http`, handles `POST /mcp` and `POST /mcp?draft=<token>`, `GET /health`, clean shutdown via `AtomicBool` + `server.unblock()`)
- Create: `crates/mcp-server/src/stdio.rs` (`run_stdio_bridge(endpoint_url_or_host)`: reads newline-delimited JSON-RPC 2.0 from stdin, forwards to running CollieCut HTTP server or local standalone `SharedProjectHost` when `--project <PATH>` is passed, writes JSON-RPC responses to stdout)
- Create: `crates/mcp-server/tests/mcp_transport_tests.rs`

**Tests (TDD-first):**
- Ephemeral `127.0.0.1:0` HTTP MCP server test: `initialize` -> `tools/list` -> `tools/call(add_title)` -> `tools/call(get_project)` -> `?draft=abc` isolated edit doesn't modify live project until committed -> clean shutdown.
- Stdio JSON-RPC round-trip test via in-memory `Cursor`/`Vec<u8>` reader/writer.

---

## Task 5: `crates/magic-agent` (DeepSeek V4.1 Multimodal Tool-Calling Loop & `@` Context)

**Files:**
- Modify: `Cargo.toml` (add `"crates/magic-agent"`)
- Create: `crates/magic-agent/Cargo.toml`
- Create: `crates/magic-agent/src/lib.rs`
- Create: `crates/magic-agent/src/config.rs` (`ProviderPreset` [`DeepSeekV41` (`https://api.deepseek.com/v1`, `deepseek-flash`), `OpenAI` (`https://api.openai.com/v1`, `gpt-4o`), `QwenVl`, `GeminiOpenAi`, `Ollama`, `Custom`], `ToolImageMode` [`FollowUpUserMessage`, `InlineToolContent`, `TextOnly`], `MagicConfig` persisted to OS app-config JSON cleanly)
- Create: `crates/magic-agent/src/mentions.rs` (`MagicPointers { playhead_us, selected_clips, in_out }`, `@playhead`, `@selected`, `@in-out`, `@<asset_name>`, `@clip:<name>`, `@marker:<name>` parser + natural time/span extraction + Editor System Prompt builder ported from Editroom `MagicAgent.brief`)
- Create: `crates/magic-agent/src/client.rs` (OpenAI-compatible Chat Completions HTTP client via `ureq` with:
  - Full tool-calling request/response parsing,
  - `reasoning_content` capture & verbatim回传 across multi-turn tool calls for DeepSeek V4.1 / R1 models,
  - Configurable `ToolImageMode` (`FollowUpUserMessage` sends text in `role: "tool"` + synthetic `role: "user"` with `data:image/jpeg;base64,...`; `InlineToolContent` embeds image parts directly; `TextOnly` strips images and notifies model to rely on `analyze_media` + `MediaNotes`),
  - `probe_provider_contract(&MagicConfig) -> ProbeReport` verifying connectivity, auth, and tool/vision capability cleanly!)
- Create: `crates/magic-agent/src/agent.rs` (`MagicMode` [`AiAgent`, `FastBeatCut`], `MagicProgressEvent` [`Status(String)`, `ToolCall { name, step }`, `Finished(MagicOutcome)`, `Failed(String)`], `run_magic_on_draft(project, pointers, request, mode, config, notes_store, cancel_flag, on_progress)`:
  - ALWAYS runs on an isolated `DraftSession` clone (`Arc<Project>`), NEVER mutating the live UI project mid-flight!
  - Supports cancellation via `AtomicBool`.
  - Enforces max turn budget (e.g. 16 turns) to cap token spend cleanly.
  - On completion, returns `MagicOutcome { updated_project: Option<Project>, summary: String, tool_calls_used: usize, changed: bool }` so `app-egui` commits it to `ProjectHistory` as **1 atomic Undo step**!)
- Create: `crates/magic-agent/tests/magic_agent_tests.rs`

**Tests (TDD-first):**
- `@playhead`, `@selected`, `@in-out`, `@asset`, `@marker` mention parsing & prompt injection tests.
- Mock local `tiny_http` OpenAI/DeepSeek server verifying:
  1. Multi-turn tool-calling loop (`get_project` -> `list_media` -> `look_at_media` -> `note_media` -> `add_title` -> final summary),
  2. Verbatim `reasoning_content`回传 on turn 2,
  3. `FollowUpUserMessage` image attachment delivery after `look_at_media` AND `TextOnly` mode stripping image bytes cleanly,
  4. Isolated draft execution leaving original `Project` untouched until caller commits, and cancellation stopping mid-loop cleanly.

---

## Task 6: `app-egui` Magic UI, Settings Panel, FTS Media Search & `--mcp` Flag

**Files:**
- Modify: `crates/app-egui/Cargo.toml` (add `media-analyzer`, `auto-planner`, `mcp-server`, `magic-agent`)
- Modify: `crates/app-egui/src/i18n.rs` (add bilingual `zh-CN`/`en` keys for Magic drawer, Settings modal, MCP toggle, provider presets, progress states)
- Create: `crates/app-egui/src/ui/magic_panel.rs` (Magic popover/drawer: `AI 剪辑师` / `快速踩点` two tabs, multiline prompt box with `@playhead` / `@selected` / `@in-out` / `@素材` quick-insert chips, Run / Stop button, live tool-step spinner & log, and last result summary banner with 1-click Undo button)
- Create: `crates/app-egui/src/ui/settings_modal.rs` (Settings modal: Provider Preset selector [DeepSeek V4.1 `deepseek-flash` default / OpenAI / Qwen-VL / Gemini / Ollama / Custom], Base URL, Model Name, masked API Key input, `ToolImageMode` selector [Auto/FollowUpUser / Inline / TextOnly], `Test Connection` button with live status, Local MCP Server enable toggle + port + `Copy MCP URL / CLI command`, saved cleanly to user config dir!)
- Modify: `crates/app-egui/src/ui/top_bar.rs` (add crisp `✦ Magic` accent button and `⚙` Settings button right next to Export)
- Modify: `crates/app-egui/src/ui/media_bin.rs` (integrate SQLite `MediaNotesStore` search into Media Bin search bar + show saved AI visual note snippet tooltip on media cards)
- Modify: `crates/app-egui/src/main.rs` (support `--mcp` CLI mode running `mcp_server::run_stdio_bridge`, wire background `MagicJob` polling + atomic 1-step Undo commit on completion, wire optional live `McpHttpServer` synchronized with `CollieCutApp`!)
- Add unit tests for Magic settings persistence, `@` chip insertion, FTS media bin filtering, and atomic Magic draft commit + Undo!

---

## Task 7: End-to-End Phase 2 Integration Verification & Release Build

**Files:**
- Create: `crates/magic-agent/tests/e2e_phase2_workflow_tests.rs`
- Verify:
  - End-to-end test with real 4K fixtures + mock DeepSeek V4.1 multimodal server: `import` -> `analyze_media` -> `look_at_media` (real JPEG contact sheet) -> `note_media` (real SQLite FTS5) -> `auto_edit` (beat-synced cut) -> `get_frame` (real headless `GpuCompositor` JPEG) -> atomic 1-step `ProjectHistory` commit & Undo -> MCP HTTP round-trip!
  - `cd /Users/weiwu/workdir/Editroom/CollieCut && cargo clippy --offline --workspace --all-targets -- -D warnings` (0 warnings)
  - `cd /Users/weiwu/workdir/Editroom/CollieCut && cargo test --offline --workspace` (100% pass across all 11 crates!)
  - `cd /Users/weiwu/workdir/Editroom/CollieCut && cargo build --offline --release -p app-egui` (`target/release/colliecut`, report binary size)
  - Merge `phase2/magic-ai-mcp` to `main` cleanly.
