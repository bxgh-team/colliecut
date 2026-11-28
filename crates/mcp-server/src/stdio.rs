//! Stdio MCP transport (`--mcp`): direct standalone host or HTTP bridge to running CollieCut.

use std::io::{BufRead, Write};
use std::path::Path;

use project_model::{Project, load_project, save_project};
use serde_json::Value;
use tracing::warn;

use crate::notes::MediaNotesStore;
use crate::protocol::{
    DEFAULT_MCP_PORT, JSONRPC_SERVER_ERROR, handle_jsonrpc_message, jsonrpc_error,
};
use crate::tools::SharedProjectHost;

/// Runs a newline-delimited JSON-RPC 2.0 MCP loop directly against `host`.
pub fn run_stdio_with_host<R: BufRead, W: Write>(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    mut reader: R,
    mut writer: W,
) -> std::io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(reply) = handle_jsonrpc_message(host, draft_token, trimmed) {
            let encoded = serde_json::to_string(&reply).unwrap_or_else(|_| reply.to_string());
            writeln!(writer, "{encoded}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Bridges newline-delimited JSON-RPC 2.0 messages from `reader` to a running CollieCut
/// Streamable HTTP MCP server at `endpoint_url`, writing JSON-RPC responses to `writer`.
pub fn run_stdio_bridge_to_http<R: BufRead, W: Write>(
    endpoint_url: &str,
    mut reader: R,
    mut writer: W,
) -> std::io::Result<()> {
    let agent = ureq::Agent::new();
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (req_id, is_notification) = inspect_incoming_frame(trimmed);

        match agent
            .post(endpoint_url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .send_string(trimmed)
        {
            Ok(resp) => {
                let status = resp.status();
                if status == 202 || status == 204 {
                    continue;
                }
                let body = resp.into_string().unwrap_or_default();
                let body_trimmed = body.trim();
                if body_trimmed.is_empty() {
                    continue;
                }
                let compact = compact_json_line(body_trimmed);
                writeln!(writer, "{compact}")?;
                writer.flush()?;
            }
            Err(ureq::Error::Status(status, resp)) => {
                if is_notification {
                    continue;
                }
                let body = resp.into_string().unwrap_or_default();
                let body_trimmed = body.trim();
                if let Ok(val) = serde_json::from_str::<Value>(body_trimmed)
                    && val.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
                {
                    let compact = serde_json::to_string(&val).unwrap_or_else(|_| val.to_string());
                    writeln!(writer, "{compact}")?;
                    writer.flush()?;
                } else {
                    let detail = if body_trimmed.is_empty() {
                        format!("MCP server at {endpoint_url} returned HTTP {status}")
                    } else {
                        format!("MCP server at {endpoint_url} returned HTTP {status}: {body_trimmed}")
                    };
                    let err_json = jsonrpc_error(req_id, JSONRPC_SERVER_ERROR, detail);
                    writeln!(writer, "{err_json}")?;
                    writer.flush()?;
                }
            }
            Err(ureq::Error::Transport(err)) => {
                if is_notification {
                    continue;
                }
                let err_json = jsonrpc_error(
                    req_id,
                    JSONRPC_SERVER_ERROR,
                    format!(
                        "Could not connect to CollieCut MCP Server at {endpoint_url} ({err}). \
                         Open CollieCut and enable the MCP Server in Settings, or pass --project <path> to run standalone."
                    ),
                );
                writeln!(writer, "{err_json}")?;
                writer.flush()?;
            }
        }
    }

    Ok(())
}

/// CLI entrypoint for `colliecut --mcp [--project <path>]`.
///
/// - When `project_path` is provided, loads (or creates) the project into a standalone
///   [`SharedProjectHost`], serves MCP directly over stdin/stdout, and saves the project on exit
///   when modified (or newly created).
/// - Otherwise, bridges stdin/stdout to the running CollieCut desktop app's local HTTP server
///   (defaulting to `http://127.0.0.1:17865/mcp`).
pub fn run_stdio_cli(
    project_path: Option<&Path>,
    endpoint_override: Option<&str>,
) -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();

    if let Some(path) = project_path {
        let existed = path.exists();
        let project = if existed {
            load_project(path)?.project
        } else {
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled");
            Project::new(title)
        };

        let notes = match MediaNotesStore::open_default() {
            Ok(store) => store,
            Err(err) => {
                warn!("Failed to open default MediaNotesStore ({err}); falling back to in-memory store");
                MediaNotesStore::open_in_memory()?
            }
        };

        let host = SharedProjectHost::new(project, notes);
        let initial_rev = host.state().history.current_revision();

        run_stdio_with_host(&host, None, stdin.lock(), stdout.lock())?;

        let current_rev = host.state().history.current_revision();
        if !existed || current_rev != initial_rev {
            save_project(&host.project_snapshot(), path)?;
        }
        Ok(())
    } else {
        let default_url = format!("http://127.0.0.1:{DEFAULT_MCP_PORT}/mcp");
        let endpoint = endpoint_override.unwrap_or(&default_url);
        run_stdio_bridge_to_http(endpoint, stdin.lock(), stdout.lock())?;
        Ok(())
    }
}

fn inspect_incoming_frame(raw: &str) -> (Value, bool) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return (Value::Null, false);
    };
    let Some(obj) = val.as_object() else {
        return (Value::Null, false);
    };
    let id = obj.get("id");
    let method = obj.get("method").and_then(Value::as_str);
    let is_valid_jsonrpc =
        obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0") && method.is_some();
    let is_notification = is_valid_jsonrpc
        && (id.is_none() || method.is_some_and(|m| m.starts_with("notifications/")));
    (id.cloned().unwrap_or(Value::Null), is_notification)
}

fn compact_json_line(raw: &str) -> String {
    if !raw.contains('\n') && !raw.contains('\r') {
        return raw.to_string();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(val) => serde_json::to_string(&val).unwrap_or_else(|_| raw.replace(['\r', '\n'], " ")),
        Err(_) => raw.replace(['\r', '\n'], " "),
    }
}
