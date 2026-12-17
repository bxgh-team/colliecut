# CollieCut `v0.11.0` Subscription CLI Magic & Closed-Loop Review Rework Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Enable no-API-key Magic AI execution via local subscription CLIs (`Claude Code`, `Codex`, `Grok`, `Antigravity`) over an ephemeral isolated loopback MCP server, and close the frame-by-frame review loop with 1-click batch & per-pin AI rework directly inside CollieCut's Review Panel.

**Architecture:** `mcp-server` gains `set_marker(action="update")` and `SharedProjectHost` runtime isolation/telemetry hooks (`disallowed_tools`, `tool_observer`, `required_draft_token`, `external_writes_blocked`). `magic-agent` adds a cross-platform `cli_runner` spawning `claude` / `codex` / `grok` / `agy` against an ephemeral `McpHttpServer::start(isolated_host, 0)` plus a unified `run_review_rework_on_draft` orchestrator supporting both Subscription CLI and OpenAI-compat API Key modes with Turn-1 frame rendering (capped at 6 pins) and deterministic `ReviewReworkReport` diffing. `app-egui` wires non-blocking CLI discovery, Settings/Magic Drawer switching, Review Panel batch & single-pin `✨` triggers, concurrent-edit lockout, persistent `17865` write-blocking during CLI runs, and stay-in-context post-rework banners.

**Tech Stack:** Rust (Edition 2024), `mcp-server` (`tiny_http`), `magic-agent`, `app-egui` (`egui 0.31`), `project-model`, `timeline-engine`, `std::process::Command`.

**Spec:** `docs/superpowers/specs/2026-12-17-v011-cli-magic-and-review-rework-design.md`

## Global Constraints

- **Zero new external crates:** Do NOT add dependencies to any `Cargo.toml`; `./scripts/verify-lgpl.sh --source-only` must pass with 0 GPL violations.
- **Zero compiler & clippy warnings:** `cargo clippy --workspace --all-targets -- -D warnings -A unknown_lints -A clippy::chunks_exact_to_as_chunks -A float_literal_f32_fallback` must pass cleanly.
- **Strict backward compatibility:** Existing `magic_config.json` and `.ccut.json` files must deserialize unchanged (`#[serde(default)]`).
- **MCP catalog stability:** Total MCP tools remain **74** (`set_marker` is extended with `action: "update"`, no new tool added).
- **Cross-platform:** macOS (arm64), Windows (x64, `CREATE_NO_WINDOW`, `.exe`/`.cmd` discovery), Linux (x64).
- **UI & i18n invariants:** Every new `TextKey` registered in `TextKey::ALL` with non-empty `Lang::ZhCn` and `Lang::En` strings; explicit high-contrast `.color(theme::TEXT_PRIMARY)` on dark-filled buttons; `review_panel.rs` fits strictly within `LEFT_DOCK_MIN_WIDTH = 256.0` (`236px` inner width) in both languages.
- **macOS Cargo Build Env:** Prefix every `cargo` command with `FFMPEG_DIR=/opt/homebrew/opt/ffmpeg@8 PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@8/lib/pkgconfig`.

## Review Focus

1. **Global MCP leak during `grok` / `agy` run when persistent `17865` server is ON:** A CLI loading `~/.grok/config.toml` or `~/.gemini/config/mcp_config.json` might invoke `17865` instead of the ephemeral draft port — pinned by Task 1's `external_writes_blocked_rejects_mutating_tools_and_allows_read_only` test and Task 4's `colliecut_app` write-lock wiring.
2. **CLI stripping `?draft=<token>` query string from MCP URL:** Some HTTP MCP clients normalize URLs and drop query parameters — pinned by Task 1's `required_draft_token_routes_queryless_http_calls_into_draft`.
3. **Partial rework / false resolution ("假解决"):** When the AI fixes Pin 1 (`set_marker(update, tint="green")`) and leaves Pin 2 red, `ReviewReworkReport` must report `resolved = [pin1], remaining = [pin2]` and NEVER auto-green Pin 2 — pinned by Task 3's `review_rework_report_tracks_partial_resolution_without_false_greens`.
4. **Zombie CLI process & leaked temp workspace on Cancel / Drop:** Clicking **Stop** or closing the app mid-run must terminate the child process and delete the temp config/snapshot directory — pinned by Task 2's `cli_runner_cancel_kills_process_and_cleans_temp_dir`.
5. **Narrow Left Dock (`256px`) overflow & concurrent mutation lockout:** Adding `✨ AI 修改待处理 (N)`, single-pin `✨` icon button, and Rework Summary Banner must never overflow `236px` inner width in `ZhCn`/`En`, and timeline/review edits must stay locked while `magic_running` — pinned by Task 4's headless layout and lockout tests.

---

### Task 1: MCP `set_marker(update)`, `SharedProjectHost` Isolation/Telemetry Hooks & Shared Pin Frame Helper

**Files:**
- Modify: `crates/mcp-server/src/tools/schema.rs` (`set_marker` `action` enum `["add", "remove", "update"]` + updated descriptions)
- Modify: `crates/mcp-server/src/tools/handlers_timeline.rs` (`tool_set_marker` handling `action == "update"` in-place preserving `MarkerId`)
- Modify: `crates/mcp-server/src/tools/host.rs` (add `disallowed_tools`, `tool_observer`, `required_draft_token`, `external_writes_blocked` + setters/getters on `SharedProjectHost`)
- Modify: `crates/mcp-server/src/tools/mod.rs` (enforce `disallowed_tools`, `external_writes_blocked` for non-`read_only` tools, and invoke `tool_observer` in `execute_tool`)
- Modify: `crates/mcp-server/src/http.rs` (apply `host.required_draft_token()` when URL query omits `?draft=`)
- Modify: `crates/mcp-server/src/tools/handlers_pro.rs` & `crates/mcp-server/src/lib.rs` (export `pub fn render_review_pin_jpeg_bytes(project: &Project, project_dir: Option<&Path>, time_us: Micros, backend: DecodeBackend) -> Option<Vec<u8>>` reusing strict exact-timestamp GPU/software rendering without unrelated-clip fallback)
- Test: `crates/mcp-server/tests/tools_and_notes_tests.rs` & `crates/mcp-server/tests/schema_parity_tests.rs`

**Interfaces:**
- Produces:
  - `set_marker(action="update", marker_id?, time?, name?, tint?)` preserving `MarkerId` and returning `{ ok, action: "update", marker_id, time, name, tint }`
  - `SharedProjectHost::set_disallowed_tools(&self, tools: HashSet<String>)`
  - `SharedProjectHost::set_tool_observer(&self, observer: Option<Arc<dyn Fn(&str) + Send + Sync>>)`
  - `SharedProjectHost::set_required_draft_token(&self, token: Option<String>)`
  - `SharedProjectHost::set_external_writes_blocked(&self, blocked: bool, reason: Option<String>)`
  - `mcp_server::render_review_pin_jpeg_bytes(project: &Project, project_dir: Option<&Path>, time_us: Micros, backend: DecodeBackend) -> Option<Vec<u8>>`

- [ ] **Step 1: Write failing tests in `crates/mcp-server/tests/tools_and_notes_tests.rs` and `crates/mcp-server/src/http.rs`**
  - `set_marker_update_preserves_marker_id_and_updates_tint_note_and_time`: adds a red pin, updates tint to `green` and note via `marker_id`, asserts `MarkerId` unchanged and errors cleanly on unknown `marker_id`.
  - `host_isolation_hooks_enforce_disallowed_tools_external_write_lock_and_observer`: verifies `set_disallowed_tools` blocks `export_video`, `set_external_writes_blocked(true, ...)` rejects `set_marker` while allowing `get_review_pins` / `get_project`, and `set_tool_observer` receives exact tool names in order.
  - `required_draft_token_routes_queryless_http_calls_into_draft`: starts `McpHttpServer::start(host, 0)` with `set_required_draft_token(Some(token))`, sends an HTTP POST to `/mcp` (no `?draft=`), verifies mutation lands strictly in the draft and leaves live `host.state().history.current()` untouched.
- [ ] **Step 2: Run failing tests**
  - Run: `cargo test -p mcp-server --test tools_and_notes_tests set_marker_update`
  - Expected: FAIL (`update` rejected / methods missing).
- [ ] **Step 3: Implement `set_marker(update)`, `SharedProjectHost` hooks, `http.rs` required-draft fallback, and `render_review_pin_jpeg_bytes`**
  - Keep `all_tool_definitions().len() == 74` exact.
  - Ensure `external_writes_blocked` checks `all_tool_definitions()` `read_only` metadata (and allows `get_*`, `list_*`, `inspect_*`, `look_at_media`, `search_*`, etc., while rejecting all mutating tools with a clear error message containing the reason).
  - Ensure `tool_observer` is cloned out of the mutex before invoking so observers can never deadlock on `host.state()`.
- [ ] **Step 4: Verify & Commit**
  - Run: `cargo test -p mcp-server --lib --test tools_and_notes_tests --test schema_parity_tests && cargo clippy -p mcp-server --all-targets -- -D warnings -A unknown_lints -A clippy::chunks_exact_to_as_chunks -A float_literal_f32_fallback`
  - Commit: `feat(mcp): add set_marker update action and SharedProjectHost draft-isolation hooks`

---

### Task 2: Subscription CLI Magic Engine (`Claude`, `Codex`, `Grok`, `Antigravity`) in `magic-agent`

**Files:**
- Modify: `crates/magic-agent/src/config.rs` (add `MagicEngine`, `CliAgentKind`, backward-compatible `engine`/`cli_agent`/`cli_model` fields on `MagicConfig`, `load_config_with_meta(path) -> (MagicConfig, bool)`)
- Create: `crates/magic-agent/src/cli_runner.rs` (cross-platform binary resolver, on-demand auth probe, per-CLI temp workspace + config/arg builders, ephemeral `McpHttpServer` runner, cooperative cancel/timeout kill, stdout JSON/stream-json summary extractor, RAII `TempRunDir`)
- Modify: `crates/magic-agent/src/lib.rs` (re-export `MagicEngine`, `CliAgentKind`, `CliAgentStatus`, `CliAuthProbeResult`, `detect_all_cli_agents`, `probe_cli_auth`)
- Modify: `crates/magic-agent/src/agent.rs` (route `MagicMode::AiAgent` + `MagicEngine::Cli` to `cli_runner::run_cli_agent_on_draft`, add `project_path: Option<&Path>` parameter or `MagicRunOptions` cleanly)
- Modify: `crates/app-egui/src/ui/magic_panel.rs` (update `MagicJob::spawn` call signature cleanly so workspace compiles)

**Interfaces:**
- Consumes: Task 1's `SharedProjectHost::{set_disallowed_tools, set_tool_observer, set_required_draft_token, set_project_path}` and `McpHttpServer::start(host, 0)`.
- Produces:
  - `MagicEngine { ApiKey, Cli }`
  - `CliAgentKind { Claude, Codex, Grok, Antigravity }` with `ALL`, `display_name()`, `binary_name()`, `login_command()`, `install_url()`
  - `CliAgentStatus { pub kind: CliAgentKind, pub installed: bool, pub binary_path: Option<PathBuf>, pub version_hint: Option<String> }`
  - `CliAuthProbeResult { pub kind: CliAgentKind, pub signed_in: Option<bool>, pub detail: String }`
  - `detect_all_cli_agents() -> Vec<CliAgentStatus>` (binary + `--version` only, fast & local)
  - `probe_cli_auth(kind: CliAgentKind) -> CliAuthProbeResult` (on-demand 6s timeout auth check)
  - `load_config_with_meta(path: Option<&Path>) -> (MagicConfig, bool)`
  - `cli_runner::run_cli_agent_on_draft(...) -> Result<MagicOutcome, MagicError>`

- [ ] **Step 1: Verify local `grok 1.0.70` project MCP TOML schema once in `/tmp`**
  - Run `tmp=$(mktemp -d) && (cd "$tmp" && grok mcp add --scope project --transport http colliecut_draft http://127.0.0.1:19999/mcp) && cat "$tmp/.grok/config.toml" && rm -rf "$tmp"` so `cli_runner.rs` emits byte-exact `.grok/config.toml` syntax.
- [ ] **Step 2: Write failing unit & mock-CLI integration tests in `crates/magic-agent/src/cli_runner.rs` and `config.rs`**
  - `magic_config_legacy_json_defaults_to_api_key_engine_and_roundtrips_cli_fields`
  - `cli_command_builders_emit_isolated_mcp_configs_for_all_four_agents` (verifies exact args & generated `.grok/config.toml` / `.agents/mcp_config.json` shadowing both `colliecut_draft` and `colliecut` to the ephemeral URL, `--strict-mcp-config` for Claude, `--ignore-user-config` + `-i` images for Codex, `--allow`/`--deny`/`--tools ""` for Grok).
  - `cli_runner_executes_mock_cli_over_ephemeral_mcp_and_isolates_live_project`: spawns a tiny mock command (or cross-platform test helper script/binary) that POSTs `set_marker(add)` + `set_marker(update, tint="green")` to the ephemeral HTTP URL, asserts live `Project` untouched, `MagicOutcome.changed == true`, `tool_calls_used >= 2`, `ToolCall` progress events emitted via server-side observer, and `TempRunDir` removed after return.
  - `cli_runner_cancel_kills_process_and_cleans_temp_dir`: spawns a sleeping mock process, flips `cancel = true`, asserts `Err(MagicError::Cancelled)` within 1s and temp dir deleted.
- [ ] **Step 3: Run failing tests** -> Expected: FAIL.
- [ ] **Step 4: Implement `config.rs` additions, `cli_runner.rs`, and `agent.rs` routing**
  - Apply `#[cfg(windows)] CommandExt::creation_flags(0x08000000)` (`CREATE_NO_WINDOW`) on Windows spawns.
  - Parse `claude` `stream-json`, `codex` `--json` JSONL, `grok` `streaming-json`, and `agy` `--output-format json` final assistant summaries cleanly with graceful fallback to stdout tail / bilingual summary.
  - Map auth-related stderr (`not logged in`, `login`, `unauthorized`, `authenticate`) into actionable bilingual hints naming `kind.login_command()`.
- [ ] **Step 5: Verify & Commit**
  - Run: `cargo test -p magic-agent && cargo check --workspace --tests && cargo clippy -p magic-agent --all-targets -- -D warnings -A unknown_lints -A clippy::chunks_exact_to_as_chunks -A float_literal_f32_fallback`
  - Commit: `feat(magic-agent): add zero-API-key subscription CLI runner for Claude, Codex, Grok, and Antigravity`

---

### Task 3: Closed-Loop Review-Pin AI Rework Orchestrator (`magic-agent`)

**Files:**
- Modify: `crates/magic-agent/src/agent.rs` (add `ReviewReworkTarget`, `ReviewReworkReport`, `rework_report: Option<ReviewReworkReport>` on `MagicOutcome`, `MAX_TURN1_PIN_SNAPSHOTS = 6`, `run_review_rework_on_draft(...)` unified across `MagicEngine::ApiKey` and `MagicEngine::Cli`)
- Modify: `crates/magic-agent/src/mentions.rs` (add `build_review_rework_system_prompt(lang_is_zh, include_vision)` and `build_review_rework_brief(project, targeted_pins, attached_snapshot_count)`)
- Modify: `crates/magic-agent/src/cli_runner.rs` (accept `initial_image_paths: &[PathBuf]` for Codex `-i` attachment & pass disallowed tools `save_project`, `export_video`, `auto_edit` for Review Rework)
- Modify: `crates/magic-agent/src/lib.rs` (re-export `ReviewReworkTarget`, `ReviewReworkReport`, `run_review_rework_on_draft`)
- Test: `crates/magic-agent/tests/magic_agent_tests.rs`

**Interfaces:**
- Consumes: Task 1's `render_review_pin_jpeg_bytes` & `set_marker(update)`, Task 2's `cli_runner::run_cli_agent_on_draft`.
- Produces:
  - `ReviewReworkTarget { AllOpen, SinglePin(MarkerId) }`
  - `ReviewReworkReport { pub targeted_pin_ids: Vec<MarkerId>, pub resolved_pin_ids: Vec<MarkerId>, pub remaining_pin_ids: Vec<MarkerId>, pub first_focus_time_us: Option<Micros> }`
  - `MagicOutcome::rework_report: Option<ReviewReworkReport>`
  - `run_review_rework_on_draft(project, pointers, target, config, project_path, notes_db_path, cache_dir, backend, lang_is_zh, cancel, on_progress) -> Result<MagicOutcome, MagicError>`

- [ ] **Step 1: Write failing tests in `crates/magic-agent/tests/magic_agent_tests.rs`**
  - `review_rework_brief_lists_chronological_open_pins_active_clips_and_caps_snapshots_at_6`: verifies 8 open pins -> brief contains all 8 chronologically with `marker_id`, SMPTE timecode, `#frame`, `active_clips`, and snapshot cap = 6 with note to call `get_frame` for remaining pins.
  - `review_rework_report_tracks_partial_resolution_without_false_greens`: runs `compute_review_rework_report` (and mock HTTP/CLI rework) where Pin 1 is updated to `Green` via `set_marker(update)` and Pin 2 remains `Red`; asserts `resolved_pin_ids == [pin1]`, `remaining_pin_ids == [pin2]`, `first_focus_time_us == Some(pin1.time_us)`.
  - `review_rework_single_pin_targets_only_requested_marker_and_blocks_destructive_tools`: verifies `SinglePin(id)` targets only that marker, errors cleanly if target is missing/already resolved or project has 0 open pins, and blocks `save_project`/`export_video`/`auto_edit`.
- [ ] **Step 2: Run failing tests** -> Expected: FAIL.
- [ ] **Step 3: Implement `build_review_rework_*`, Turn-1 frame rendering (up to 6 JPEGs for API-Key multimodal `ChatMessage::user_parts` and Codex `-i` temp files), and `run_review_rework_on_draft`**
  - In `ApiKey` mode when `config.tool_image_mode.supports_vision()`: render up to 6 targeted pin frames via `mcp_server::render_review_pin_jpeg_bytes` and attach directly in the initial `ChatMessage::user_parts(...)` alongside labeled text captions (`Pin #1 [00:00:12:08 #368]: ...`).
  - Always disallow `save_project`, `export_video`, and `auto_edit` on the isolated host during Review Rework.
  - Compute `ReviewReworkReport` deterministically by comparing `final_project.markers` against `targeted_pin_ids`.
- [ ] **Step 4: Verify & Commit**
  - Run: `cargo test -p magic-agent && cargo check --workspace --tests && cargo clippy -p magic-agent --all-targets -- -D warnings -A unknown_lints -A clippy::chunks_exact_to_as_chunks -A float_literal_f32_fallback`
  - Commit: `feat(magic-agent): add closed-loop Review Rework orchestrator with Turn-1 frame context and deterministic report`

---

### Task 4: GUI Wiring (Settings CLI Picker, Review Panel AI Rework UX, Lockout & `17865` Write-Guard) + Docs Sync

**Files:**
- Modify: `crates/app-egui/src/state.rs` (add `cli_statuses: Vec<CliAgentStatus>`, `cli_auth_probe: Option<CliAuthProbeResult>`, `review_rework_report: Option<ReviewReworkReport>`, `review_rework_summary: Option<String>`, `review_rework_active: bool`, `config_existed_on_disk: bool`, `user_chose_magic_engine: bool`; clear `review_rework_*` in `clear_review_edit_state()`)
- Modify: `crates/app-egui/src/ui/mod.rs` (add `UiActions::{start_review_rework_all, start_review_rework_pin: Option<MarkerId>, stop_magic, refresh_cli_statuses, probe_cli_auth: Option<CliAgentKind>, focus_review_time_us: Option<Micros>, undo_review_rework}`)
- Modify: `crates/app-egui/src/ui/settings_modal.rs` (add `MagicEngine` switcher `本机 CLI 订阅（免 API Key）` vs `API Key / 本地模型`, 4-CLI selector `Claude Code / Codex / Grok / Antigravity` with `Ready / Not Found` status badges, optional model override, and on-demand `检测登录 / Check Auth` background probe)
- Modify: `crates/app-egui/src/ui/magic_panel.rs` (add `MagicJob::spawn_review_rework`, pass `project_path` + `base_live_rev`, show active CLI/API badge + quick switcher pill + fresh-config suggestion pill when API key is empty and a CLI is installed)
- Modify: `crates/app-egui/src/ui/review_panel.rs` (add top `✨ AI 修改待处理 (N)` button, live progress + `停止 / Stop` strip while running, per-pin `✨` quick-fix button on open pins, dismissible post-rework result banner `[定位第 1 条] [撤销] [×]`, lockout edits while `state.magic_running`)
- Modify: `crates/app-egui/src/main.rs` & `crates/app-egui/src/shortcuts.rs` (startup non-blocking CLI discovery + fresh-install memory auto-default; activate/release `set_external_writes_blocked` on persistent `17865` `mcp_host` during CLI runs; stay-in-Review-Panel commit without `MagicShow`/zoom-reset/`playhead=0`; check `base_live_rev` before commit; cancel `magic_job` on `new_project`/`open_project`/`open_storyboard`; gate destructive shortcuts/voiceover while `state.magic_running`)
- Modify: `crates/app-egui/src/i18n.rs` (bilingual `ZhCn` & `En` keys registered in `TextKey::ALL`)
- Modify: `docs/AI_AGENT_GUIDE.md`, `docs/AI_AGENT_GUIDE.zh-CN.md`, `docs/USER_GUIDE.md`, `docs/USER_GUIDE.zh-CN.md` (document `set_marker(update)`, 4-CLI no-API-key Magic, and Review Panel 1-click AI Rework; verify tool count stays **74**)
- Test: `crates/app-egui/src/ui/review_panel.rs`, `crates/app-egui/src/ui/settings_modal.rs`, `crates/app-egui/tests/timeline_ui_tests.rs`

**Interfaces:**
- Consumes: Task 1–3 APIs (`MagicEngine`, `CliAgentKind`, `detect_all_cli_agents`, `probe_cli_auth`, `load_config_with_meta`, `ReviewReworkTarget`, `ReviewReworkReport`, `run_review_rework_on_draft`, `SharedProjectHost::set_external_writes_blocked`).

- [ ] **Step 1: Write failing tests in `crates/app-egui`**
  - In `review_panel.rs`: extend `left_dock_tabs_and_review_panel_never_overflow_at_min_width_bilingually` to include the new `✨ AI 修改待处理 (12)` top button, per-pin `✨` icon button, and post-rework result banner at `LEFT_DOCK_MIN_WIDTH = 256.0` (`236px` inner width) in both `ZhCn` and `En`, asserting `max_x <= panel_rect.max.x + 1.0`.
  - In `review_panel.rs`: `review_panel_ai_buttons_emit_batch_single_and_lock_during_running` (verifies batch click, single-pin click, running progress+stop state, and edit lockout while `magic_running == true`).
  - In `settings_modal.rs`: `settings_modal_renders_cli_subscription_engine_selector_bilingually` (verifies all 4 CLIs render cleanly with `Ready`/`Not Found` states and `Check Auth` button in `ZhCn` & `En`).
  - In `timeline_ui_tests.rs`: `magic_running_locks_destructive_timeline_shortcuts_while_allowing_playback_and_scrub`.
- [ ] **Step 2: Run failing tests** -> Expected: FAIL.
- [ ] **Step 3: Implement GUI wiring, `17865` write-lock, stay-in-Review-Panel commit, onboarding redirect, i18n, and docs sync**
  - When clicking `✨` while unconfigured (`ApiKey` with empty key OR `Cli` with uninstalled binary), open Settings (`state.settings_modal_open = true`) and set a clear bilingual hint in `state.status_message` (mentioning any detected installed CLI if `ApiKey` is empty!).
  - When `MagicOutcome` has `rework_report: Some(report)`: commit atomically without `MagicShow`, preserve `zoom` and `playhead_us` (user clicks `[定位第 1 条 / Inspect]` to jump), keep `LeftPanelTab::Review` active, and show the inline result banner.
  - Unconditionally clear `mcp_host.set_external_writes_blocked(false, None)` whenever a CLI Magic job finishes, fails, cancels, or is dropped.
- [ ] **Step 4: Run full workspace verification & Commit**
  - Run:
    - `./scripts/verify-lgpl.sh --source-only`
    - `cargo clippy --workspace --all-targets -- -D warnings -A unknown_lints -A clippy::chunks_exact_to_as_chunks -A float_literal_f32_fallback`
    - `cargo test -p project-model -p audio-engine -p timeline-engine -p magic-agent --lib`
    - `cargo test -p magic-agent --test magic_agent_tests`
    - `cargo test -p mcp-server --lib --test schema_parity_tests --test tools_and_notes_tests --test library_mcp_tests`
    - `cargo test -p app-egui --lib --test timeline_ui_tests`
  - Commit: `feat(ui,docs): wire 4-CLI zero-API-key Magic, Review Panel AI Rework UX, and sync guides`
