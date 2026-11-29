//! Local-only (`127.0.0.1`) Streamable HTTP JSON-RPC 2.0 MCP server backed by `tiny_http`.

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use serde_json::json;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
use tracing::warn;

use crate::protocol::{
    JSONRPC_PARSE_ERROR, handle_jsonrpc_message_with_agent, jsonrpc_error, parse_draft_query,
};
use crate::tools::SharedProjectHost;

/// Hard upper bound on incoming HTTP POST body size (4 MiB) to prevent OOM on malformed requests.
pub const MAX_REQUEST_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Embedded loopback-only (`127.0.0.1`) Streamable HTTP MCP server.
pub struct McpHttpServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    server_ref: Option<Arc<Server>>,
    handle: Option<JoinHandle<()>>,
}

impl McpHttpServer {
    /// Starts the Streamable HTTP MCP server bound strictly to `127.0.0.1:<port>`.
    ///
    /// Pass `port = 0` to let the OS assign an ephemeral loopback port (ideal for tests).
    pub fn start(host: SharedProjectHost, port: u16) -> Result<Self, std::io::Error> {
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], port));
        let server = Server::http(bind_addr).map_err(|err| {
            err.downcast::<std::io::Error>()
                .map(|io_err| *io_err)
                .unwrap_or_else(|other| std::io::Error::other(other.to_string()))
        })?;

        let addr = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| std::io::Error::other("MCP server did not bind an IP address"))?;

        let server_ref = Arc::new(server);
        let shutdown = Arc::new(AtomicBool::new(false));

        let thread_server = Arc::clone(&server_ref);
        let thread_shutdown = Arc::clone(&shutdown);
        let handle = thread::Builder::new()
            .name("colliecut-mcp-http".to_string())
            .spawn(move || {
                while !thread_shutdown.load(Ordering::Acquire) {
                    match thread_server.recv() {
                        Ok(request) => {
                            if thread_shutdown.load(Ordering::Acquire) {
                                break;
                            }
                            handle_http_request(&host, request);
                        }
                        Err(err) => {
                            if thread_shutdown.load(Ordering::Acquire) {
                                break;
                            }
                            warn!("MCP HTTP recv error: {err}");
                        }
                    }
                }
            })?;

        Ok(Self {
            addr,
            shutdown,
            server_ref: Some(server_ref),
            handle: Some(handle),
        })
    }

    /// Returns the bound loopback socket address (`127.0.0.1:<port>`).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the Streamable HTTP MCP endpoint URL (`http://127.0.0.1:<port>/mcp`).
    pub fn endpoint_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.addr.port())
    }

    /// Signals shutdown, unblocks the listener thread, joins it, and closes the listening socket.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(server_ref) = self.server_ref.take() {
            server_ref.unblock();
            drop(server_ref);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_http_request(host: &SharedProjectHost, mut request: Request) {
    let raw_url = request.url().to_string();
    let path = raw_url
        .split('#')
        .next()
        .unwrap_or(&raw_url)
        .split('?')
        .next()
        .unwrap_or(&raw_url);

    let origin_header = request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("origin"))
        .map(|h| h.value.as_str().trim().to_string());

    let cors_origin = match origin_header.as_deref() {
        Some(origin) if is_local_origin(origin) => Some(origin.to_string()),
        Some(_) => None,
        None => None,
    };

    match (request.method(), path) {
        (Method::Get, "/health") => {
            let body = json!({
                "status": "ok",
                "server": "colliecut",
                "version": env!("CARGO_PKG_VERSION"),
            })
            .to_string();
            let resp = json_response(200, body, cors_origin.as_deref());
            let _ = request.respond(resp);
        }
        (_, "/health") => {
            let mut resp = json_response(
                405,
                json!({ "error": "method not allowed" }).to_string(),
                cors_origin.as_deref(),
            );
            add_header(&mut resp, "Allow", "GET");
            let _ = request.respond(resp);
        }
        (Method::Options, "/mcp") => {
            let mut resp = Response::empty(StatusCode(204));
            let allow_origin = match origin_header.as_deref() {
                Some(origin) if is_local_origin(origin) => Some(origin),
                Some(_) => None,
                None => Some("http://127.0.0.1"),
            };
            if let Some(origin) = allow_origin {
                add_header(&mut resp, "Access-Control-Allow-Origin", origin);
                add_header(&mut resp, "Vary", "Origin");
            }
            add_header(&mut resp, "Access-Control-Allow-Methods", "POST, OPTIONS");
            add_header(
                &mut resp,
                "Access-Control-Allow-Headers",
                "Content-Type, Accept, Mcp-Session-Id",
            );
            add_header(&mut resp, "Access-Control-Max-Age", "600");
            let _ = request.respond(resp);
        }
        (Method::Post, "/mcp") => {
            if let Some(origin) = origin_header.as_deref()
                && !is_local_origin(origin)
            {
                let resp = json_response(
                    403,
                    json!({ "error": "forbidden cross-origin request" }).to_string(),
                    None,
                );
                let _ = request.respond(resp);
                return;
            }

            if let Some(len) = request.body_length()
                && len > MAX_REQUEST_BODY_BYTES
            {
                let mut resp = json_response(
                    413,
                    json!({ "error": "request body exceeds maximum allowed size (4 MiB)" })
                        .to_string(),
                    cors_origin.as_deref(),
                );
                add_header(&mut resp, "Connection", "close");
                let _ = request.respond(resp);
                return;
            }

            let mut buf = Vec::new();
            let limit = (MAX_REQUEST_BODY_BYTES as u64) + 1;
            if let Err(err) = request.as_reader().take(limit).read_to_end(&mut buf) {
                let mut resp = json_response(
                    400,
                    json!({ "error": format!("failed to read request body: {err}") }).to_string(),
                    cors_origin.as_deref(),
                );
                add_header(&mut resp, "Connection", "close");
                let _ = request.respond(resp);
                return;
            }

            if buf.len() > MAX_REQUEST_BODY_BYTES {
                let mut resp = json_response(
                    413,
                    json!({ "error": "request body exceeds maximum allowed size (4 MiB)" })
                        .to_string(),
                    cors_origin.as_deref(),
                );
                add_header(&mut resp, "Connection", "close");
                let _ = request.respond(resp);
                return;
            }

            let body = match String::from_utf8(buf) {
                Ok(s) => s,
                Err(_) => {
                    let err_val = jsonrpc_error(
                        serde_json::Value::Null,
                        JSONRPC_PARSE_ERROR,
                        "Parse error: request body is not valid UTF-8",
                    );
                    let resp = json_response(200, err_val.to_string(), cors_origin.as_deref());
                    let _ = request.respond(resp);
                    return;
                }
            };

            let agent_header = request
                .headers()
                .iter()
                .find(|h| {
                    let k = h.field.as_str().as_str();
                    k.eq_ignore_ascii_case("x-agent-name") || k.eq_ignore_ascii_case("x-mcp-client")
                })
                .map(|h| h.value.as_str().trim().to_string())
                .filter(|s| !s.is_empty());

            let draft_token = parse_draft_query(&raw_url);
            match handle_jsonrpc_message_with_agent(
                host,
                draft_token.as_deref(),
                agent_header.as_deref(),
                &body,
            ) {
                Some(reply) => {
                    let payload =
                        serde_json::to_string(&reply).unwrap_or_else(|_| reply.to_string());
                    let resp = json_response(200, payload, cors_origin.as_deref());
                    let _ = request.respond(resp);
                }
                None => {
                    let mut resp = Response::empty(StatusCode(202));
                    if let Some(origin) = cors_origin.as_deref() {
                        add_header(&mut resp, "Access-Control-Allow-Origin", origin);
                        add_header(&mut resp, "Vary", "Origin");
                    }
                    let _ = request.respond(resp);
                }
            }
        }
        (_, "/mcp") => {
            let mut resp = json_response(
                405,
                json!({ "error": "method not allowed" }).to_string(),
                cors_origin.as_deref(),
            );
            add_header(&mut resp, "Allow", "POST, OPTIONS");
            let _ = request.respond(resp);
        }
        _ => {
            let resp = json_response(
                404,
                json!({ "error": "not found" }).to_string(),
                cors_origin.as_deref(),
            );
            let _ = request.respond(resp);
        }
    }
}

fn json_response(status: u16, body: String, cors_origin: Option<&str>) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut resp = Response::from_string(body).with_status_code(StatusCode(status));
    add_header(&mut resp, "Content-Type", "application/json; charset=utf-8");
    if let Some(origin) = cors_origin {
        add_header(&mut resp, "Access-Control-Allow-Origin", origin);
        add_header(&mut resp, "Vary", "Origin");
    }
    resp
}

fn add_header<R: Read>(resp: &mut Response<R>, name: &str, value: &str) {
    if let Ok(header) = Header::from_bytes(name.as_bytes(), value.as_bytes()) {
        resp.add_header(header);
    }
}

/// Returns `true` strictly for `http://localhost[:port]` or `http://127.0.0.1[:port]`.
fn is_local_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://") else {
        return false;
    };
    if rest.contains('/') || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return false;
    }
    let (host, port_opt) = match rest.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    if host != "localhost" && host != "127.0.0.1" {
        return false;
    }
    match port_opt {
        None => true,
        Some(p) => {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok()
        }
    }
}
