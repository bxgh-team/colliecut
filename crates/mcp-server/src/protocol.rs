//! MCP JSON-RPC 2.0 protocol dispatcher and query parameter helpers.

use serde_json::{Value, json};

use crate::tools::{
    SERVER_INSTRUCTIONS, SharedProjectHost, execute_tool, tool_definitions_mcp,
};

/// Supported Model Context Protocol revision.
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// Default local loopback port for CollieCut's built-in Streamable HTTP MCP server.
pub const DEFAULT_MCP_PORT: u16 = 17865;

/// Standard JSON-RPC 2.0 error codes.
pub const JSONRPC_PARSE_ERROR: i64 = -32700;
pub const JSONRPC_INVALID_REQUEST: i64 = -32600;
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
pub const JSONRPC_INVALID_PARAMS: i64 = -32602;
pub const JSONRPC_SERVER_ERROR: i64 = -32000;

/// Builds a JSON-RPC 2.0 success response object.
pub(crate) fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Builds a JSON-RPC 2.0 error response object.
pub(crate) fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

/// Handles a single JSON-RPC 2.0 request or notification for CollieCut's MCP server.
///
/// Returns `None` for MCP notifications (requests without `id` or whose `method` begins with
/// `"notifications/"`), signalling callers to emit no response line on stdio or HTTP `202 Accepted`.
pub fn handle_jsonrpc_message(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    raw_body: &str,
) -> Option<Value> {
    handle_jsonrpc_message_with_agent(host, draft_token, None, raw_body)
}

/// Same as [`handle_jsonrpc_message`], with an optional external agent display-name hint
/// (e.g. from `X-Agent-Name` HTTP header) for live `AgentPresence` cursor tracking.
pub fn handle_jsonrpc_message_with_agent(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    agent_hint: Option<&str>,
    raw_body: &str,
) -> Option<Value> {
    let parsed: Value = match serde_json::from_str(raw_body) {
        Ok(value) => value,
        Err(err) => {
            return Some(jsonrpc_error(
                Value::Null,
                JSONRPC_PARSE_ERROR,
                format!("Parse error: {err}"),
            ));
        }
    };

    let Some(obj) = parsed.as_object() else {
        return Some(jsonrpc_error(
            Value::Null,
            JSONRPC_INVALID_REQUEST,
            "Invalid Request: expected JSON object",
        ));
    };

    let id = obj.get("id");
    if let Some(id_val) = id
        && !matches!(id_val, Value::Null | Value::Number(_) | Value::String(_))
    {
        return Some(jsonrpc_error(
            Value::Null,
            JSONRPC_INVALID_REQUEST,
            "Invalid Request: 'id' must be a string, number, or null",
        ));
    }

    let err_id = id.cloned().unwrap_or(Value::Null);

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(jsonrpc_error(
            err_id,
            JSONRPC_INVALID_REQUEST,
            "Invalid Request: 'jsonrpc' must be \"2.0\"",
        ));
    }

    let Some(method) = obj
        .get("method")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    else {
        return Some(jsonrpc_error(
            err_id,
            JSONRPC_INVALID_REQUEST,
            "Invalid Request: missing or non-string 'method'",
        ));
    };

    // MCP notifications carry no response body (HTTP 202 Accepted / silent on stdio).
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }

    let req_id = id.cloned().unwrap_or(Value::Null);

    let response = match method {
        "initialize" => {
            if let Some(raw_name) = obj
                .get("params")
                .and_then(|p| p.get("clientInfo"))
                .and_then(|ci| ci.get("name"))
                .and_then(Value::as_str)
            {
                host.set_last_client_name(normalize_agent_name(raw_name));
            }
            jsonrpc_result(
                req_id,
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "colliecut",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": SERVER_INSTRUCTIONS,
                }),
            )
        }
        "ping" => jsonrpc_result(req_id, json!({})),
        "tools/list" => jsonrpc_result(
            req_id,
            json!({
                "tools": tool_definitions_mcp(),
            }),
        ),
        "tools/call" => {
            handle_tools_call(host, draft_token, agent_hint, req_id, obj.get("params"))
        }
        _ => jsonrpc_error(
            req_id,
            JSONRPC_METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        ),
    };

    Some(response)
}

fn normalize_agent_name(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("claude") {
        "Claude".to_string()
    } else if lower.contains("codex") {
        "Codex".to_string()
    } else if lower.contains("chatgpt") || lower.contains("openai") {
        "ChatGPT".to_string()
    } else if lower.contains("cursor") {
        "Cursor".to_string()
    } else if lower.contains("antigravity") || lower.contains("gemini") {
        "Antigravity".to_string()
    } else if lower.contains("windsurf") {
        "Windsurf".to_string()
    } else {
        raw.trim().chars().take(24).collect()
    }
}

fn handle_tools_call(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    agent_hint: Option<&str>,
    req_id: Value,
    params: Option<&Value>,
) -> Value {
    let Some(params_obj) = params.and_then(Value::as_object) else {
        return jsonrpc_error(
            req_id,
            JSONRPC_INVALID_PARAMS,
            "Invalid params: 'params' must be an object",
        );
    };

    let Some(tool_name) = params_obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return jsonrpc_error(
            req_id,
            JSONRPC_INVALID_PARAMS,
            "Invalid params: missing or non-string 'name'",
        );
    };

    let args = match params_obj.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(val) if val.is_object() => val.clone(),
        Some(_) => {
            return jsonrpc_error(
                req_id,
                JSONRPC_INVALID_PARAMS,
                "Invalid params: 'arguments' must be an object",
            );
        }
    };

    let arg_draft_token = args
        .get("draft_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_draft = draft_token.or(arg_draft_token);

    let tool_result = execute_tool(host, effective_draft, tool_name, &args);
    if effective_draft.is_none() {
        let agent_name = agent_hint
            .filter(|s| !s.trim().is_empty())
            .map(normalize_agent_name)
            .or_else(|| host.last_client_name())
            .unwrap_or_else(|| "MCP Agent".to_string());
        let clip_id = args
            .get("clip_id")
            .and_then(Value::as_str)
            .map(project_model::ClipId::from_string);
        let time_us = args
            .get("time")
            .or_else(|| args.get("start"))
            .or_else(|| args.get("at"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|s| (s * project_model::time::MICROS_PER_SEC as f64).round() as i64);
        host.record_agent_presence(agent_name, tool_name, clip_id, time_us);
    }
    jsonrpc_result(req_id, tool_result.to_mcp_json())
}

/// Extracts and URL-decodes the `?draft=<token>` query parameter from a URL or request target.
///
/// Returns `None` if `draft` is absent or decodes to an empty / whitespace-only string.
pub fn parse_draft_query(url: &str) -> Option<String> {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let (_, query) = without_fragment.split_once('?')?;

    for pair in query.split('&') {
        if let Some((key, raw_val)) = pair.split_once('=')
            && key == "draft"
        {
            let decoded = percent_decode(raw_val);
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
