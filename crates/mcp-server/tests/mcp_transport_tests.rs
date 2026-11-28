use std::io::Cursor;

use mcp_server::{
    DEFAULT_MCP_PORT, MAX_REQUEST_BODY_BYTES, MCP_PROTOCOL_VERSION, McpHttpServer,
    SERVER_INSTRUCTIONS, SharedProjectHost, handle_jsonrpc_message, parse_draft_query,
    run_stdio_bridge_to_http, run_stdio_with_host, tool_definitions_mcp,
};
use project_model::Project;
use serde_json::{Value, json};

fn make_host() -> SharedProjectHost {
    SharedProjectHost::in_memory(Project::new("Transport Test")).expect("in-memory host")
}

fn post_json(url: &str, body: &str) -> (u16, String) {
    match ureq::post(url)
        .set("Content-Type", "application/json")
        .send_string(body)
    {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.into_string().unwrap_or_default();
            (status, text)
        }
        Err(ureq::Error::Status(status, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            (status, text)
        }
        Err(err) => panic!("unexpected transport error for POST {url}: {err}"),
    }
}

#[test]
fn protocol_initialize_ping_and_notifications() {
    let host = make_host();
    assert_eq!(MCP_PROTOCOL_VERSION, "2025-03-26");
    assert_eq!(DEFAULT_MCP_PORT, 17865);

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test-client", "version": "1.0" }
        }
    });
    let init_resp = handle_jsonrpc_message(&host, None, &init_req.to_string())
        .expect("initialize must return a JSON-RPC response");
    assert_eq!(init_resp["jsonrpc"], "2.0");
    assert_eq!(init_resp["id"], 1);
    assert_eq!(init_resp["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
    assert_eq!(init_resp["result"]["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "colliecut");
    assert!(
        !init_resp["result"]["serverInfo"]["version"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );
    assert_eq!(init_resp["result"]["instructions"], SERVER_INSTRUCTIONS);

    // Notification without id -> None
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    assert!(handle_jsonrpc_message(&host, None, &notif.to_string()).is_none());

    // Notification with notifications/ prefix even if id is supplied -> None
    let notif_with_id = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "notifications/cancelled"
    });
    assert!(handle_jsonrpc_message(&host, None, &notif_with_id.to_string()).is_none());

    // Arbitrary method without id -> treated as notification -> None
    let no_id = json!({
        "jsonrpc": "2.0",
        "method": "ping"
    });
    assert!(handle_jsonrpc_message(&host, None, &no_id.to_string()).is_none());

    // Ping with id -> {}
    let ping_req = json!({
        "jsonrpc": "2.0",
        "id": "ping-1",
        "method": "ping"
    });
    let ping_resp = handle_jsonrpc_message(&host, None, &ping_req.to_string())
        .expect("ping must return response");
    assert_eq!(ping_resp["id"], "ping-1");
    assert_eq!(ping_resp["result"], json!({}));
}

#[test]
fn protocol_jsonrpc_error_codes() {
    let host = make_host();

    // Parse error -32700
    let parse_err = handle_jsonrpc_message(&host, None, "{not valid json")
        .expect("parse error must return response");
    assert_eq!(parse_err["error"]["code"], -32700);
    assert_eq!(parse_err["id"], Value::Null);

    // Invalid request -32600 (not an object)
    let arr_err = handle_jsonrpc_message(&host, None, "[1, 2, 3]")
        .expect("non-object request must return error");
    assert_eq!(arr_err["error"]["code"], -32600);

    // Invalid request -32600 (wrong jsonrpc version)
    let bad_ver = json!({ "jsonrpc": "1.0", "id": 2, "method": "ping" });
    let ver_err = handle_jsonrpc_message(&host, None, &bad_ver.to_string())
        .expect("wrong jsonrpc version must return error");
    assert_eq!(ver_err["error"]["code"], -32600);
    assert_eq!(ver_err["id"], 2);

    // Invalid request -32600 (missing method)
    let no_method = json!({ "jsonrpc": "2.0", "id": 3 });
    let method_missing_err = handle_jsonrpc_message(&host, None, &no_method.to_string())
        .expect("missing method must return error");
    assert_eq!(method_missing_err["error"]["code"], -32600);
    assert_eq!(method_missing_err["id"], 3);

    // Method not found -32601
    let unknown_method = json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/unknown" });
    let not_found = handle_jsonrpc_message(&host, None, &unknown_method.to_string())
        .expect("unknown method must return error");
    assert_eq!(not_found["error"]["code"], -32601);
    assert_eq!(not_found["id"], 4);

    // Invalid params -32602 (tools/call missing name)
    let bad_call = json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {} });
    let bad_call_resp = handle_jsonrpc_message(&host, None, &bad_call.to_string())
        .expect("missing tool name must return error");
    assert_eq!(bad_call_resp["error"]["code"], -32602);
    assert_eq!(bad_call_resp["id"], 5);

    // Invalid params -32602 (arguments not an object)
    let bad_args = json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "get_project", "arguments": [1, 2] }
    });
    let bad_args_resp = handle_jsonrpc_message(&host, None, &bad_args.to_string())
        .expect("non-object arguments must return error");
    assert_eq!(bad_args_resp["error"]["code"], -32602);

    // Unknown tool returns MCP tool-level isError: true
    let unknown_tool = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": { "name": "does_not_exist" }
    });
    let unknown_tool_resp = handle_jsonrpc_message(&host, None, &unknown_tool.to_string())
        .expect("unknown tool must return result");
    assert_eq!(unknown_tool_resp["id"], 7);
    assert_eq!(unknown_tool_resp["result"]["isError"], true);
}

#[test]
fn protocol_parse_draft_query_cases() {
    assert_eq!(parse_draft_query("/mcp?draft=abc"), Some("abc".to_string()));
    assert_eq!(
        parse_draft_query("/mcp?foo=1&draft=session-42&bar=2"),
        Some("session-42".to_string())
    );
    assert_eq!(
        parse_draft_query("/mcp?draft=hello%20world"),
        Some("hello world".to_string())
    );
    assert_eq!(
        parse_draft_query("http://127.0.0.1:17865/mcp?draft=tok-9#section"),
        Some("tok-9".to_string())
    );
    assert_eq!(parse_draft_query("/mcp?draft="), None);
    assert_eq!(parse_draft_query("/mcp?draft=%20%20"), None);
    assert_eq!(parse_draft_query("/mcp"), None);
    assert_eq!(parse_draft_query("/mcp?other=123"), None);
}

#[test]
fn protocol_tools_list_and_image_content_mapping() {
    let host = make_host();

    let list_req = json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" });
    let list_resp = handle_jsonrpc_message(&host, None, &list_req.to_string())
        .expect("tools/list must respond");
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), tool_definitions_mcp().len());
    assert!(tools.iter().any(|t| t["name"] == "add_title"));
    assert!(tools.iter().any(|t| t["name"] == "begin_draft"));

    // Generate a tiny PNG on disk, import it, and call look_at_media to verify image content mapping.
    let tmp_dir = std::env::temp_dir().join(format!(
        "colliecut-mcp-transport-img-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let img_path = tmp_dir.join("sample.png");
    let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([200, 80, 40, 255]));
    img.save(&img_path).expect("save sample png");

    let import_req = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": {
            "name": "import_media",
            "arguments": { "paths": [img_path.to_string_lossy()] }
        }
    });
    let import_resp = handle_jsonrpc_message(&host, None, &import_req.to_string())
        .expect("import_media response");
    assert_eq!(import_resp["result"]["isError"], false);
    let import_payload: Value =
        serde_json::from_str(import_resp["result"]["content"][0]["text"].as_str().unwrap())
            .expect("import JSON");
    let asset_id = import_payload["imported"][0]["asset_id"]
        .as_str()
        .expect("asset_id")
        .to_string();

    let look_req = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": {
            "name": "look_at_media",
            "arguments": { "asset_id": asset_id }
        }
    });
    let look_resp = handle_jsonrpc_message(&host, None, &look_req.to_string())
        .expect("look_at_media response");
    assert_eq!(look_resp["result"]["isError"], false);
    let items = look_resp["result"]["content"].as_array().expect("content array");
    let img_item = items
        .iter()
        .find(|item| item["type"] == "image")
        .expect("expected MCP image content item");
    assert_eq!(img_item["mimeType"], "image/jpeg");
    assert!(!img_item["data"].as_str().unwrap_or("").is_empty());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn http_server_full_lifecycle_draft_isolation_and_limits() {
    let host = make_host();
    let mut server = McpHttpServer::start(host.clone(), 0).expect("start ephemeral HTTP server");

    assert!(server.addr().ip().is_loopback());
    assert_eq!(server.addr().ip().to_string(), "127.0.0.1");
    assert_eq!(
        server.endpoint_url(),
        format!("http://127.0.0.1:{}/mcp", server.addr().port())
    );

    let base = format!("http://127.0.0.1:{}", server.addr().port());
    let mcp_url = server.endpoint_url();

    // GET /health
    let health_resp = ureq::get(&format!("{base}/health"))
        .call()
        .expect("GET /health");
    assert_eq!(health_resp.status(), 200);
    let health_json: Value = health_resp.into_json().expect("health json");
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["server"], "colliecut");
    assert!(!health_json["version"].as_str().unwrap_or("").is_empty());

    // OPTIONS /mcp with local Origin -> 204 + echoed Origin
    let opt_local = ureq::request("OPTIONS", &mcp_url)
        .set("Origin", "http://localhost:3000")
        .call()
        .expect("OPTIONS /mcp local");
    assert_eq!(opt_local.status(), 204);
    assert_eq!(
        opt_local.header("Access-Control-Allow-Origin"),
        Some("http://localhost:3000")
    );

    // OPTIONS /mcp with remote Origin -> 204 but NO Access-Control-Allow-Origin
    let opt_remote = ureq::request("OPTIONS", &mcp_url)
        .set("Origin", "https://evil.example")
        .call()
        .expect("OPTIONS /mcp remote");
    assert_eq!(opt_remote.status(), 204);
    assert_eq!(opt_remote.header("Access-Control-Allow-Origin"), None);

    // POST /mcp with remote or spoofed Origins -> 403 Forbidden (CSRF / DNS-rebinding defense)
    for bad_origin in [
        "https://evil.example",
        "http://localhost.evil.com",
        "http://127.0.0.1.evil.com",
        "http://evil@localhost",
        "https://localhost:3000",
        "http://localhost:+80",
    ] {
        let post_remote = ureq::post(&mcp_url)
            .set("Origin", bad_origin)
            .set("Content-Type", "application/json")
            .send_string(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string());
        assert!(
            matches!(post_remote, Err(ureq::Error::Status(403, _))),
            "expected 403 for Origin '{bad_origin}', got {post_remote:?}"
        );
    }

    // Unknown route -> 404, wrong method on /mcp -> 405
    let err_404 = ureq::get(&format!("{base}/nope")).call();
    assert!(matches!(err_404, Err(ureq::Error::Status(404, _))));
    let err_405 = ureq::get(&mcp_url).call();
    assert!(matches!(err_405, Err(ureq::Error::Status(405, _))));

    // initialize -> 200
    let (status, body) = post_json(
        &mcp_url,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
    );
    assert_eq!(status, 200);
    let init_val: Value = serde_json::from_str(&body).expect("init json");
    assert_eq!(init_val["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);

    // notifications/initialized -> 202 Accepted
    let (status, body) = post_json(
        &mcp_url,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
    );
    assert_eq!(status, 202);
    assert!(body.is_empty());

    // tools/list -> 200
    let (status, body) = post_json(
        &mcp_url,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string(),
    );
    assert_eq!(status, 200);
    let list_val: Value = serde_json::from_str(&body).expect("list json");
    assert!(!list_val["result"]["tools"].as_array().unwrap().is_empty());

    // tools/call(add_title) on live timeline
    let (status, body) = post_json(
        &mcp_url,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "add_title",
                "arguments": { "text": "Live Intro", "start": 0.0, "duration": 2.0 }
            }
        })
        .to_string(),
    );
    assert_eq!(status, 200);
    let add_val: Value = serde_json::from_str(&body).expect("add_title json");
    assert_eq!(add_val["result"]["isError"], false);

    // tools/call(get_project) verifies live title clip
    let (status, body) = post_json(
        &mcp_url,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "get_project", "arguments": {} }
        })
        .to_string(),
    );
    assert_eq!(status, 200);
    let gp_val: Value = serde_json::from_str(&body).expect("get_project json");
    let gp_inner: Value =
        serde_json::from_str(gp_val["result"]["content"][0]["text"].as_str().unwrap())
            .expect("inner project json");
    assert_eq!(gp_inner["clips"].as_array().unwrap().len(), 1);

    // Draft session isolation via ?draft=<token>
    let (status, body) = post_json(
        &mcp_url,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "begin_draft", "arguments": { "token": "iso-1" } }
        })
        .to_string(),
    );
    assert_eq!(status, 200);
    let begin_val: Value = serde_json::from_str(&body).expect("begin_draft json");
    assert_eq!(begin_val["result"]["isError"], false);

    let draft_url = format!("{mcp_url}?draft=iso-1");
    let (status, body) = post_json(
        &draft_url,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "add_title",
                "arguments": { "text": "Draft Only", "start": 3.0, "duration": 2.0 }
            }
        })
        .to_string(),
    );
    assert_eq!(status, 200);
    let draft_add: Value = serde_json::from_str(&body).expect("draft add_title json");
    assert_eq!(draft_add["result"]["isError"], false);

    // Draft sees 2 clips; live STILL sees 1 clip
    let (_, draft_gp_body) = post_json(
        &draft_url,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": "get_project" }
        })
        .to_string(),
    );
    let draft_gp_outer: Value = serde_json::from_str(&draft_gp_body).unwrap();
    let draft_gp_inner: Value =
        serde_json::from_str(draft_gp_outer["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(draft_gp_inner["clips"].as_array().unwrap().len(), 2);
    assert_eq!(host.project_snapshot().clips.len(), 1);

    // Commit draft -> live now has 2 clips as 1 atomic undo step
    let (status, commit_body) = post_json(
        &mcp_url,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "commit_draft",
                "arguments": { "token": "iso-1", "label": "Commit HTTP draft" }
            }
        })
        .to_string(),
    );
    assert_eq!(status, 200);
    let commit_val: Value = serde_json::from_str(&commit_body).unwrap();
    assert_eq!(commit_val["result"]["isError"], false);
    assert_eq!(host.project_snapshot().clips.len(), 2);

    // Verify committed draft became 1 atomic Undo step on live history
    assert!(host.state().history.undo().is_some());
    assert_eq!(host.project_snapshot().clips.len(), 1);
    assert!(host.state().history.redo().is_some());
    assert_eq!(host.project_snapshot().clips.len(), 2);

    // Invalid JSON -> -32700 Parse Error
    let (status, bad_json_body) = post_json(&mcp_url, "{broken");
    assert_eq!(status, 200);
    let bad_json_val: Value = serde_json::from_str(&bad_json_body).unwrap();
    assert_eq!(bad_json_val["error"]["code"], -32700);

    // Oversized body (> MAX_REQUEST_BODY_BYTES) -> 413 Payload Too Large
    let huge = "x".repeat(MAX_REQUEST_BODY_BYTES + 128);
    let (status, _) = post_json(&mcp_url, &huge);
    assert_eq!(status, 413);

    // Clean shutdown
    server.stop();
    let after_stop = ureq::get(&format!("{base}/health")).call();
    assert!(after_stop.is_err());
}

#[test]
fn stdio_direct_host_round_trip() {
    let host = make_host();
    let input = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        String::new(),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }).to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "add_title",
                "arguments": { "text": "Stdio Title", "start": 0.0, "duration": 2.5 }
            }
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "get_project", "arguments": {} }
        })
        .to_string(),
    ]
    .join("\n")
        + "\n";

    let mut output = Vec::new();
    run_stdio_with_host(&host, None, Cursor::new(input.as_bytes()), &mut output)
        .expect("stdio direct host");

    let rendered = String::from_utf8(output).expect("utf8 output");
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 4, "notification and blank line produce no output");

    let r1: Value = serde_json::from_str(lines[0]).unwrap();
    let r2: Value = serde_json::from_str(lines[1]).unwrap();
    let r3: Value = serde_json::from_str(lines[2]).unwrap();
    let r4: Value = serde_json::from_str(lines[3]).unwrap();

    assert_eq!(r1["id"], 1);
    assert_eq!(r1["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
    assert_eq!(r2["id"], 2);
    assert_eq!(r2["result"], json!({}));
    assert_eq!(r3["id"], 3);
    assert_eq!(r3["result"]["isError"], false);
    assert_eq!(r4["id"], 4);

    let proj: Value =
        serde_json::from_str(r4["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(proj["clips"].as_array().unwrap().len(), 1);
    assert_eq!(host.project_snapshot().clips.len(), 1);
}

#[test]
fn stdio_bridge_forwards_to_http_and_reports_unreachable_cleanly() {
    let host = make_host();
    let mut server = McpHttpServer::start(host.clone(), 0).expect("start ephemeral HTTP server");
    let endpoint = server.endpoint_url();

    let input = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "add_title",
                "arguments": { "text": "Bridged Title", "start": 1.0, "duration": 2.0 }
            }
        })
        .to_string(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "get_project", "arguments": {} }
        })
        .to_string(),
    ]
    .join("\n")
        + "\n";

    let mut out = Vec::new();
    run_stdio_bridge_to_http(&endpoint, Cursor::new(input.as_bytes()), &mut out)
        .expect("stdio bridge");

    let rendered = String::from_utf8(out).expect("utf8 output");
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 3, "notification returns 202 and writes nothing");

    let r1: Value = serde_json::from_str(lines[0]).unwrap();
    let r2: Value = serde_json::from_str(lines[1]).unwrap();
    let r3: Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(r1["result"]["serverInfo"]["name"], "colliecut");
    assert_eq!(r2["result"]["isError"], false);
    let proj: Value =
        serde_json::from_str(r3["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(proj["clips"].as_array().unwrap().len(), 1);
    assert_eq!(host.project_snapshot().clips.len(), 1);

    // Stop server and verify unreachable endpoint yields actionable JSON-RPC -32000 error
    server.stop();

    let unreachable_in =
        json!({ "jsonrpc": "2.0", "id": 77, "method": "initialize" }).to_string() + "\n";
    let mut err_out = Vec::new();
    run_stdio_bridge_to_http(&endpoint, Cursor::new(unreachable_in.as_bytes()), &mut err_out)
        .expect("bridge handles unreachable server without crashing");
    let err_rendered = String::from_utf8(err_out).expect("utf8");
    let err_lines: Vec<&str> = err_rendered.lines().collect();
    assert_eq!(err_lines.len(), 1);
    let err_val: Value = serde_json::from_str(err_lines[0]).unwrap();
    assert_eq!(err_val["id"], 77);
    assert_eq!(err_val["error"]["code"], -32000);
    let msg = err_val["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg.contains("CollieCut") && msg.contains("--project"),
        "expected actionable message, got: {msg}"
    );
}

#[test]
fn stdio_bridge_forwards_over_10mib_response() {
    let payload_len = 11 * 1024 * 1024;
    let server = tiny_http::Server::http("127.0.0.1:0").expect("start mock large-response server");
    let addr = server.server_addr().to_ip().expect("ip addr");
    let endpoint = format!("http://127.0.0.1:{}/mcp", addr.port());

    let handle = std::thread::spawn(move || {
        if let Ok(req) = server.recv() {
            let big = "A".repeat(payload_len);
            let body = json!({
                "jsonrpc": "2.0",
                "id": 55,
                "result": { "payload": big }
            })
            .to_string();
            let mut resp = tiny_http::Response::from_string(body);
            if let Ok(h) = tiny_http::Header::from_bytes(b"Content-Type", b"application/json") {
                resp.add_header(h);
            }
            let _ = req.respond(resp);
        }
    });

    let input = json!({ "jsonrpc": "2.0", "id": 55, "method": "tools/call" }).to_string() + "\n";
    let mut out = Vec::new();
    run_stdio_bridge_to_http(&endpoint, Cursor::new(input.as_bytes()), &mut out)
        .expect("bridge >10 MiB response");

    handle.join().expect("mock server thread");

    let rendered = String::from_utf8(out).expect("utf8");
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 1);
    let parsed: Value = serde_json::from_str(lines[0]).expect("valid JSON-RPC response");
    assert_eq!(parsed["id"], 55);
    assert_eq!(
        parsed["result"]["payload"].as_str().map(str::len),
        Some(payload_len)
    );
}

#[test]
fn stdio_supports_draft_token_argument_isolation_and_atomic_commit() {
    let host = make_host();
    let reqs = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "begin_draft", "arguments": { "token": "stdio-draft-1" } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "add_title",
                "arguments": {
                    "draft_token": "stdio-draft-1",
                    "text": "Draft Only Title",
                    "start": 0.0,
                    "duration": 2.0
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "get_project", "arguments": {} }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "get_project", "arguments": { "draft_token": "stdio-draft-1" } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "commit_draft",
                "arguments": { "draft_token": "stdio-draft-1", "label": "Stdio Draft Commit" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "get_project", "arguments": {} }
        }),
    ];

    let input: String = reqs.iter().map(|r| format!("{r}\n")).collect();
    let mut out = Vec::new();
    run_stdio_with_host(&host, None, Cursor::new(input.as_bytes()), &mut out).expect("stdio run");
    let rendered = String::from_utf8(out).expect("utf8");
    let resps: Vec<Value> = rendered
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json"))
        .collect();
    assert_eq!(resps.len(), 6);

    let parse_tool_json = |resp: &Value| -> Value {
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("tool text");
        serde_json::from_str(text).expect("tool json")
    };

    // Before commit: live project still has 0 clips, while draft has 1 clip!
    let live_before = parse_tool_json(&resps[2]);
    let draft_before = parse_tool_json(&resps[3]);
    assert_eq!(live_before["clips"].as_array().unwrap().len(), 0);
    assert_eq!(draft_before["clips"].as_array().unwrap().len(), 1);

    // Commit reports changed=true and live now has 1 clip in 1 atomic Undo step!
    let committed = parse_tool_json(&resps[4]);
    assert_eq!(committed["changed"], true);
    let live_after = parse_tool_json(&resps[5]);
    assert_eq!(live_after["clips"].as_array().unwrap().len(), 1);
    assert_eq!(host.state().history.undo_len(), 1);
}
