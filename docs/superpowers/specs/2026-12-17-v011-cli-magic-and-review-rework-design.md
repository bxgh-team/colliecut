# CollieCut `v0.11.0` Design: Subscription CLI Magic (No API Key) & Closed-Loop Review-Pin AI Rework

**Date:** 2026-12-17
**Status:** Draft (pending user approval)
**Target Version:** `v0.11.0`

---

## 1. Intent & Why

CollieCut `v0.10.0` promoted Frame-by-Frame Review Pins into a first-class Left Dock panel (`审片 / Review`) and exposed `get_review_pins` over MCP, while built-in `Magic AI` executes multi-turn tool calls on an isolated draft via OpenAI-compatible API keys.

Two high-friction gaps still separate CollieCut from an effortless creator experience:

1. **API-Key Friction on Built-In Magic:** Many creators already pay for **Claude Code (`claude`)**, **OpenAI Codex (`codex`)**, **Grok (`grok`)**, or **Antigravity (`agy`)** subscriptions on their machine. Requiring them to apply for and paste separate pay-as-you-go API keys creates unnecessary setup friction (whereas Editroom's Magic lets users run their existing Claude/ChatGPT CLI subscriptions with *"No API key needed"*). At the same time, CollieCut must keep its cross-platform advantage by **preserving** direct API-key / local Ollama support (DeepSeek, Qwen, OpenAI, Gemini, Ollama) and offline `FastBeatCut`.
2. **Last-Mile Review Rework Disconnect:** Today, after pinning frame issues in the Review Panel, a user must click *"Copy for Agent"* and switch to an external terminal/IDE, or manually apply edits. Normal creators should be able to click **one button inside the Review Panel** (`✨ AI 修改待处理 (N)` or per-pin `✨`), watch the AI inspect the exact pinned frames, apply surgical fixes in 1 atomic Undo step, mark only actually resolved pins green, and verify each change without losing timeline zoom or playhead context.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
1. **Subscription CLI Magic Engine (No API Key):** Support 4 local subscription CLIs as first-class Magic execution backends alongside existing OpenAI-compat API Key and offline `FastBeatCut`:
   - **Claude Code (`claude`)**
   - **OpenAI Codex (`codex`)**
   - **Grok CLI (`grok`)**
   - **Antigravity CLI (`agy`)**
2. **Ephemeral Loopback Isolated MCP Architecture:** Every CLI Magic run spins up a dedicated, short-lived `McpHttpServer::start(isolated_host, 0)` on `127.0.0.1:<ephemeral_port>` hosting **only a cloned draft** of the project. Works even when the user's persistent Local MCP Server (`17865`) is disabled, and guarantees **zero accidental mutation of the live timeline**.
3. **Closed-Loop Review-Pin AI Rework:**
   - Extend `set_marker` MCP tool with `action: "update"` (in-place tint & note update by `marker_id`, preserving `MarkerId` and keeping MCP tool count cleanly at **74**).
   - Add **batch** (`✨ AI 按批注修改 (N)`) and **single-pin** (`✨`) rework triggers directly in `review_panel.rs`, seamlessly backed by whichever Magic engine is active (Subscription CLI or API Key).
   - Provide **Turn-1 visual frame context** (auto-rendered exact-timestamp JPEG frames for up to **6** targeted open pins when vision is enabled; beyond 6, the model calls `get_frame` on demand).
   - Keep review context intact on completion: do **not** jump playhead to `00:00` or reset timeline zoom; show an inline **Rework Summary Banner** in the Review Panel (`resolved N / M`, jump-to-first-addressed pin, and 1-click Undo).
4. **Honest Availability & Graceful Onboarding:** Auto-detect installed CLIs across macOS, Windows, and Linux (including common install paths like `~/.local/bin`, `~/.nvm`, Homebrew, Cargo/npm shims). If the chosen CLI isn't installed or signed in (or API key is missing in API mode), surface a clear, actionable status/install/login/settings button—never fail silently.

### Non-Goals
- Running interactive terminal login flows inside CollieCut's egui canvas (we check auth status non-interactively and provide a clear command/button hint or open Settings).
- Per-pin independent Accept/Reject sub-draft cherry-picking (mathematically invalid when Pin 1 trims/ripples/retimes the timeline and shifts Pin 2's timestamp).
- Adding new external Rust crates (strict MIT + LGPL-2.1+ compliance, zero new crates in `Cargo.toml`).
- Replacing or deprecating the existing OpenAI-compatible API Key backend or offline `FastBeatCut`.

### Anti-Goals (Failure Even If Technically Working)
- **Live timeline leak:** A CLI subprocess connecting to the user's global `~/.grok/config.toml` or `~/.gemini/config/mcp_config.json` `colliecut` entry on port `17865` and mutating the live project directly instead of the isolated draft.
- **False resolution ("假解决"):** Auto-marking all open pins green unconditionally after Magic finishes, even when the AI skipped or failed to fix a pin. Only pins explicitly updated to `tint = "green"` by the AI (via `set_marker(action="update")`) count as resolved.
- **Zombie CLI processes or leaked temp directories:** Closing CollieCut or clicking **Stop** must terminate the spawned CLI subprocess, shut down the ephemeral MCP server, and remove the per-run temp directory cleanly.
- **Disrupting review context:** Jumping to `00:00`, auto-playing from start, or resetting timeline zoom after Review Rework completes.

---

## 3. Architectural Approaches Considered

### 3.1 How Subscription CLIs Connect to CollieCut's Draft
- **Option 1 (Rejected — Editroom's shared-port approach):** Reuse the persistent `CollieCutApp::mcp_server` (`127.0.0.1:17865`) with `?draft=<token>`.
  - *Tradeoff:* Forces enabling/starting the user-facing port `17865` server, risks port conflicts, couples UI `mcp_host` synchronization with background Magic runs, and still allows a CLI that loads global MCP config to call the live endpoint without `?draft=`.
- **Option 2 (Chosen — Ephemeral Isolated Loopback MCP Server per CLI Run):** Inside `magic-agent`, spin up `McpHttpServer::start(isolated_host, 0)` on an OS-assigned loopback port for the duration of the run, hosting **only** the cloned draft + a dedicated `draft_token`, with a server-side tool-call observer and disallowed-tool filter (`save_project`, `export_video`, `auto_edit` in Review Rework).
  - *Tradeoff:* Zero port conflicts, works when Local MCP (`17865`) is OFF, 100% live-timeline isolation regardless of CLI global config behavior, and uniform real-time `Step N: <tool_name>` progress events across all 4 CLIs even if a CLI's stdout JSON format changes.

### 3.2 Review-Pin Rework Commit & Verification UX
- **Option A (Chosen):** Single atomic Undo commit + stay in Review Panel + inline Rework Summary Banner (with jump-to-pin & 1-click Undo).
  - *Tradeoff:* Mathematically sound under ripple/trim/speed edits, reuses CollieCut's battle-tested `ProjectHistory` undo stack, minimal cognitive overhead.
- **Option B (Rejected):** Dual-track per-pin Accept/Reject preview staging.
  - *Tradeoff:* Breaks when timeline mutations shift downstream timestamps; high state complexity and regression surface.

---

## 4. Detailed Design

### 4.1 MCP Server Extensions (`crates/mcp-server`)

1. **`set_marker` `action: "update"` (`schema.rs`, `handlers_timeline.rs`)**
   - Extend `set_marker.input_schema.properties.action.enum` from `["add", "remove"]` to `["add", "remove", "update"]`.
   - When `action == "update"`:
     - Locate marker by `marker_id` (required for `update`, or fallback to nearest within `0.1s` of `time` if `marker_id` omitted).
     - Update `tint` (when provided), `name` / note (when provided), and/or `time` (when provided) **in-place**, preserving `MarkerId`.
     - Return `{ "ok": true, "action": "update", "marker_id": ..., "time": ..., "name": ..., "tint": ... }`.
   - Keeps MCP tool catalog at **74 tools** (no breaking count churn; `schema_parity_tests.rs` & `AI_AGENT_GUIDE*.md` updated to document `update`).

2. **Server-Side Isolation & Live Tool Observer on `SharedProjectHost` (`tools/host.rs`, `tools/mod.rs`, `http.rs`)**
   - Add optional runtime hooks on `SharedProjectHost` (defaulting to `None` / empty for normal external MCP usage):
     - `set_disallowed_tools(HashSet<String>)`: rejects calls to specified tool names with a clear `ToolResult::error("Tool '<name>' is disabled during this Magic session")` before execution (defense-in-depth alongside CLI flags).
     - `set_tool_observer(Arc<dyn Fn(&str) + Send + Sync>)`: invoked right when `execute_tool` dispatches a tool call, allowing `magic-agent` to emit uniform `MagicProgressEvent::ToolCall { step, name }` across every CLI backend (`claude`, `codex`, `grok`, `agy`).
     - `set_required_draft_token(Option<String>)`: when set on an ephemeral CLI server, even if a CLI strips query parameters from the MCP URL, `handle_http_request` automatically routes every call into that isolated draft token (so every edit always lands in the isolated draft!).
     - `set_project_dir(Option<PathBuf>)`: lets `magic-agent` pass the real `project_dir` so relative media paths and `get_review_pins(render_snapshots: true)` resolve identically to the GUI.
     - `set_external_writes_blocked(bool, Option<String>)`: **Builder-check ruling (Anti-Goal #1 hard guarantee)** — while any CLI Magic job is active, `CollieCutApp` activates this write lock on its persistent `17865` `mcp_host` (clearing it unconditionally when the job finishes/cancels/drops). Even if `grok` or `agy` loads a global `~/.grok/config.toml` or `~/.gemini/config/mcp_config.json` `colliecut` entry pointing at `17865`, mutating calls against the live timeline are deterministically rejected. In addition, `<run_dir>/.agents/mcp_config.json` and `<run_dir>/.grok/config.toml` shadow both `colliecut_draft` and `colliecut` to the ephemeral isolated draft URL.

### 4.2 Subscription CLI Backend (`crates/magic-agent`)

#### Configuration (`crates/magic-agent/src/config.rs`)
Add backward-compatible fields to `MagicConfig` (all `#[serde(default)]` so existing `magic_config.json` files load unchanged):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MagicEngine {
    /// Direct OpenAI-compatible HTTP API (DeepSeek, OpenAI, Qwen, Gemini, Ollama, Custom).
    #[default]
    ApiKey,
    /// Local subscription CLI (no API key needed; uses user's Claude/Codex/Grok/Antigravity plan).
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAgentKind {
    #[default]
    Claude,
    Codex,
    Grok,
    Antigravity,
}
```

Add on `MagicConfig`:
- `#[serde(default)] pub engine: MagicEngine` (defaults to `ApiKey` for existing saved configs).
  - **Builder-check ruling (Fresh-install onboarding):** `load_config_with_meta()` reports `config_existed_on_disk: bool`. On app startup, a fast non-blocking background thread runs binary-only CLI detection (`<50ms`). If `!config_existed_on_disk` AND `api_key` (including env vars) is empty AND the user hasn't manually changed the engine, runtime `magic_config.engine` auto-selects `MagicEngine::Cli` + the first installed CLI (`Claude -> Codex -> Grok -> Antigravity`) in memory without writing disk until Save or manual switch. If a saved `magic_config.json` already exists on `ApiKey` with an empty key, stay on `ApiKey` and show a 1-click **"Switch to `<CLI>` (No API Key)"** shortcut pill in the Magic Drawer & Settings.
- `#[serde(default)] pub cli_agent: CliAgentKind`
- `#[serde(default)] pub cli_model: String` (optional model override; empty = CLI default)

#### CLI Discovery & Health Probing (`crates/magic-agent/src/cli_runner.rs`)
- Pure-Rust cross-platform binary resolver (`detect_cli_binary(kind: CliAgentKind) -> Option<PathBuf>`):
  - Checks `PATH` augmented with standard user install directories:
    - macOS/Linux: `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.grok/bin`, `~/.npm-global/bin`, `~/.cargo/bin`, and active `~/.nvm/versions/node/*/bin` (picking newest semver).
    - Windows: `PATH`, `%LOCALAPPDATA%\Programs`, `%USERPROFILE%\.local\bin`, `%APPDATA%\npm`, `%USERPROFILE%\.grok\bin` (`.exe` / `.cmd`).
  - **Builder-check ruling (Auth probing vs startup speed):** Automatic background discovery at startup and on Settings open checks **binary presence + `--version` only** (`CliAgentStatus { installed, binary_path, version_hint, install_hint }`)—instant, local, zero Keychain popups or network stalls. In **Settings -> CLI mode**, the existing **"测试连接 / Test Connection"** button becomes **"检测登录 / Check Auth"**, invoking an on-demand non-interactive background probe (`claude auth status --json`, `codex login status`, `grok inspect`, `agy --version`) via `ProbeJob` (6s timeout) with clear signed-in / login-command feedback, supplemented by reactive stderr auth hints on run failure.

#### Per-CLI Invocation & Isolation (`crates/magic-agent/src/cli_runner.rs`)
Each CLI run creates a fresh temp directory `colliecut_magic_<pid>_<seq>` (cleaned up via an RAII `TempRunDir` guard on normal exit, error, cancel, or drop) and starts `McpHttpServer::start(isolated_host, 0)` serving `url = format!("http://127.0.0.1:{port}/mcp?draft={draft_token}")`.

All 4 CLIs use a unique MCP server name **`colliecut_draft`** (and `isolated_host.set_required_draft_token(Some(draft_token))` as defense-in-depth):

| CLI | Binary | MCP Attachment | Headless & Safety Flags | Visual Frames (Review Rework) |
|---|---|---|---|---|
| **Claude Code** | `claude` | `--mcp-config '{"mcpServers":{"colliecut_draft":{"type":"http","url":"<url>"}}}' --strict-mcp-config` | `-p --output-format stream-json --verbose --no-session-persistence --tools "" --allowedTools "mcp__colliecut_draft" [--model <m>]` (prompt via stdin) | Prompt instructs calling `get_frame` or reading attached temp snapshot JPEGs? Since `--tools ""` disables file Read, Claude uses MCP `get_frame` on demand (and `get_review_pins` returns `active_clips` + exact `timecode`) |
| **Codex** | `codex` | `-c 'mcp_servers.colliecut_draft.url="<url>"' -c 'mcp_servers.colliecut_draft.tool_timeout_sec=180'` | `exec --json --ephemeral --skip-git-repo-check --ignore-user-config -s read-only -C <run_dir> -c 'approval_policy="never"' [-i <pin_1.jpg> ...] [-m <m>] -` (prompt via stdin) | Native `-i <pin_N.jpg>` attaches up to 6 rendered pin snapshots directly on Turn 1! |
| **Grok CLI** | `grok` | Writes `<run_dir>/.grok/config.toml` defining `[mcp_servers.colliecut_draft]` (and shadowing `colliecut` -> `<url>`) | `--cwd <run_dir> --prompt-file <run_dir>/prompt.txt --output-format streaming-json --always-approve --no-plan --no-subagents --disable-web-search --tools "" --allow "mcp__colliecut_draft" --deny "mcp__colliecut" [-m <m>]` | Uses MCP `get_frame` + `get_review_pins` |
| **Antigravity CLI** | `agy` | Writes `<run_dir>/.agents/mcp_config.json` defining both `colliecut_draft` and shadowed `colliecut` -> `<url>` | `current_dir(<run_dir>)`, `-p <prompt> --output-format json --mode auto --sandbox [--model <m>]` (with `17865` write-locked on persistent host; if headless MCP tool execution requires `--dangerously-skip-permissions`, isolate strictly inside empty `<run_dir>` + `17865` write-lock and explicitly note sandbox boundary in UI tooltip) | Uses MCP `get_frame` + `get_review_pins` |

*(Builder decision recorded: verify exact `grok` `.grok/config.toml` schema by running `grok mcp add --scope project --transport http` once inside a throwaway `/tmp` test dir during implementation, and keep `agy` invocation flags aligned with official `antigravity.google/docs/cli/reference.md`.)*

#### Process Lifecycle, Cancellation & Output Extraction
- Spawn child with `stdin(Stdio::piped())`, `stdout(Stdio::piped())`, `stderr(Stdio::piped())`.
- On Windows, suppress console popup window (`CREATE_NO_WINDOW`) via `#[cfg(windows)] CommandExt::creation_flags(0x08000000)`.
- Poll child exit in a 50ms loop checking `cancel.load(Ordering::Acquire)` and total run timeout (`max(config.timeout_secs * 4, 300)` seconds for multi-turn CLI runs).
- On cancellation or timeout: `child.kill()` + `child.wait()`, return `Err(MagicError::Cancelled)` / `Err(MagicError::Timeout)`, drop `McpHttpServer` and `TempRunDir`.
- Read stdout/stderr on lightweight reader threads so pipe buffers never deadlock.
- Extract concise final summary from the CLI's JSON/streaming-JSON output (falling back cleanly to plain stdout tail or a bilingual default summary based on `changed` + resolved pin count), and surface concise stderr on non-zero exit (including auth-expired hints like `"Please run 'claude auth login'"` / `"codex login"` / `"grok login"` / `"agy"`).

---

### 4.3 Closed-Loop Review-Pin AI Rework (`crates/magic-agent` + `crates/app-egui`)

#### Request & Outcome Contract (`crates/magic-agent/src/agent.rs`, `mentions.rs`)
Add a dedicated `ReviewReworkScope` (or `MagicTaskKind`) cleanly into `magic-agent`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewReworkTarget {
    /// Fix all open (`tint != Green`) review pins in chronological order.
    AllOpen,
    /// Fix a single specific review pin by `MarkerId`.
    SinglePin(MarkerId),
}
```

Extend `MagicOutcome` (or include optional `rework_report: Option<ReviewReworkReport>`):
```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewReworkReport {
    pub targeted_pin_ids: Vec<MarkerId>,
    pub resolved_pin_ids: Vec<MarkerId>,
    pub remaining_pin_ids: Vec<MarkerId>,
    pub first_focus_time_us: Option<Micros>,
}
```
How `ReviewReworkReport` is computed deterministically (never trusting LLM prose!):
- Before running, record `targeted_pin_ids` (all open pin IDs for `AllOpen`, or `[pin_id]` for `SinglePin`).
- After the draft finishes, diff `final_project.markers` against `targeted_pin_ids`:
  - A targeted pin is in `resolved_pin_ids` iff its marker in `final_project.markers` now has `tint == MarkerTint::Green`.
  - Otherwise it is in `remaining_pin_ids`.
  - `first_focus_time_us` = timestamp of the first resolved pin (or first targeted pin if none resolved), so the UI can offer a 1-click **"复核第 1 条 / Inspect #1"** seek button without jumping to `00:00`!

#### Structured Review Rework Prompt & Turn-1 Visual Frames (`magic-agent`)
1. **Prompt Builder (`build_review_rework_brief`)**:
   - Lists every targeted pin chronologically with exact `marker_id`, `timecode` (`HH:MM:SS:FF`), `#frame`, `time_s`, `tint` (`Red` urgent / `Yellow` note), `note`, and overlapping `active_clips` (`clip_id`, track, name, time span).
   - Clear instructions:
     - Only modify what the targeted review pins ask for; do **not** delete unrelated clips or rebuild the timeline.
     - For each pin you genuinely fix, call `set_marker(action="update", marker_id="<id>", tint="green")` (preserving the user's original note or appending a brief `[AI: ...]` suffix only if helpful).
     - If a pin cannot be fulfilled (e.g. missing footage or ambiguous request), leave its tint unchanged (`red`/`yellow`) and briefly explain why in your final summary.
     - Never call `save_project` or `export_video`.
2. **Turn-1 Frame Rendering (Capped at 6 Pins)**:
   - When `include_vision` (API Key mode with `ToolImageMode != TextOnly`) or `CliAgentKind::Codex` (`-i` image flags):
     - Pre-render up to **6** targeted pins' exact timeline frames using the existing strict exact-timestamp snapshot renderer (shared helper from `mcp-server` / `timeline-engine`, graceful no-op if unavailable or black gap).
     - In **API Key mode**: attach those base64 JPEGs directly in the initial `ChatMessage::user_parts(...)` alongside their pin labels so the model sees every frame on Turn 1!
     - In **Codex CLI mode**: pass `-i <run_dir>/pin_01.jpg ...` directly to `codex exec`.
     - In **Claude / Grok / Antigravity CLI mode**: the system brief tells them to call `get_frame(time=...)` on targeted pins before making visual edits (and `get_review_pins` is available if they need to re-read full state).

#### Review Panel & Magic Drawer UI (`crates/app-egui`)
1. **Magic Drawer & Settings (`magic_panel.rs`, `settings_modal.rs`)**:
   - In **Settings -> AI 剪辑模型**: add an engine switcher:
     - **`本机 CLI 订阅（免 API Key） / Local CLI Subscription (No API Key)`**: radio/selector for **`Claude Code` / `Codex` / `Grok` / `Antigravity`**, showing live green `已安装 / Ready` or muted `未安装 / Not Found` badge + optional model override input + refresh button.
     - **`API Key / 本地模型 / API Key / Local Model`**: existing DeepSeek / OpenAI / Qwen / Gemini / Ollama / Custom form (completely preserved!).
   - In **Magic Drawer (`magic_panel.rs`)**: show active backend pill (e.g., `CLI · Claude Code` or `DeepSeek V4.1`) with a 1-click quick switcher so users can toggle between their installed CLIs, API Key, and offline `FastBeatCut` without leaving the workspace.
2. **Review Panel (`crates/app-egui/src/ui/review_panel.rs`)**:
   - **Top Primary Action Bar** (responsive inside `LEFT_DOCK_MIN_WIDTH = 256px`):
     - When `open_count > 0` and not running: purple-accent primary button **`✨ AI 修改待处理 (N)` / `✨ Fix Open with AI (N)`** (explicit `TEXT_PRIMARY` contrast).
     - When running a Review Rework job: compact live progress strip showing current `Step N: <tool_name>` + **`停止 / Stop`** button.
     - When `open_count == 0`: button disabled with clear tooltip.
   - **Per-Pin Card Quick Action**:
     - On open (`tint != Green`) pin cards, add a compact `18×18` **`✨`** icon button beside `○` / `✎` / `×` (disabled while Magic or voiceover recording is active) to trigger `ReviewReworkTarget::SinglePin(marker.id)`.
   - **Onboarding When Unconfigured**:
     - If `engine == ApiKey` and API key is empty (for key-requiring presets), OR `engine == Cli` and selected CLI binary is not found: clicking `✨` opens **Settings** directly and sets a clear helpful hint (and if another CLI *is* installed on the machine while `ApiKey` is empty, mention it in the hint!).
   - **Post-Rework Inline Result Banner (Stay in Context!)**:
     - When `MagicOutcome` with `rework_report: Some(report)` commits:
       - Commits `updated_project` as **1 atomic Undo step** via `EditorState::apply_magic_outcome`.
       - Does **NOT** run `MagicShow` full-timeline zoom reset or `playhead = 0` autoplay!
       - Stays on `LeftPanelTab::Review` and renders a crisp dismissible banner:
         - e.g. `✓ AI 已解决 2/3 条批注` + `[定位第 1 条 / Inspect]` + `[撤销 / Undo]` + `[×]`, plus 1-line AI summary tooltip/preview.
       - Automatically clears when user switches projects (`new_project` / `open_project` / `open_storyboard`).

---

## 5. Constraints & Invariants

- **Zero new external crates:** Uses only `std::process::Command`, `std::thread`, existing `mcp_server::McpHttpServer`, `serde`, `serde_json`, `egui`. `./scripts/verify-lgpl.sh --source-only` must report 0 violations.
- **Cross-platform:** Works cleanly on macOS (arm64), Windows (x64, `CREATE_NO_WINDOW`, `.exe`/`.cmd` resolution), and Linux (x64).
- **Backward compatibility:** Existing `magic_config.json` and `.ccut.json` deserialize cleanly with zero migration needed.
- **UI invariants:** Every new `TextKey` registered in `TextKey::ALL` with `ZhCn` & `En`; `review_panel.rs` must continue passing the headless `LEFT_DOCK_MIN_WIDTH = 256px` non-overflow layout test in both languages (including with the new `✨` per-pin button and primary AI button!).
- **Concurrent edit & voiceover lockout (Builder-check ruling):**
  - While `state.magic_running` is true (either Magic Drawer or Review Rework), lock destructive timeline/inspector/review-pin mutations and shortcuts (keeping playhead scrubbing, playback preview, tab switching, and the **Stop** button interactive—reusing the exact same gating pattern as voiceover recording), and cancel any in-flight `magic_job` on `new_project` / `open_project` / `open_storyboard`.
  - Additionally capture `base_live_rev` on `MagicJob` as a defensive guard before committing `MagicOutcome`: if `state.live_revision() != base_live_rev` (should be unreachable under lockout), surface an explicit conflict warning rather than silently overwriting user changes.
  - Starting Review Rework is disabled while `state.voiceover.is_active()`, and starting voiceover recording is disabled while `state.magic_running`.

---

## 6. Left to the Builder (Implementation Plan Scope)

- Exact TOML serialization test against the local `grok 1.0.70` CLI (`grok mcp add --scope project`) to ensure `<run_dir>/.grok/config.toml` matches `grok`'s parser byte-for-byte.
- Mock CLI executable integration test (using a tiny cross-platform test helper or mock script / Rust test binary) that connects to the ephemeral `McpHttpServer`, calls `get_review_pins`, `patch_clip`, and `set_marker(action="update", tint="green")`, and verifies end-to-end draft isolation, live `ToolCall` progress events, `ReviewReworkReport` accuracy, cancellation cleanup, and 1-step Undo.
- Updating `docs/AI_AGENT_GUIDE*.md` and `docs/USER_GUIDE*.md` to document `set_marker(action="update")`, Subscription CLI Magic (`Claude` / `Codex` / `Grok` / `Antigravity`), and 1-click Review Panel AI Rework.
