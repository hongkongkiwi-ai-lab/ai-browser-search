//! Model Context Protocol (MCP) JSON-RPC 2.0 handler for stdio and Streamable HTTP.

use crate::config::render_url_template;
use crate::pipeline::{route_query, PipelineDeps};
use crate::server::AppState;
use anyhow::Result;
use axum::http::{header, HeaderMap};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_STDIO_LINE_BYTES: usize = 2 * 1024 * 1024;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let da = Sha256::digest(a);
    let db = Sha256::digest(b);
    let mut diff = 0u8;
    for (x, y) in da.iter().zip(db.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn negotiate_protocol_version(params: &Value) -> &'static str {
    if let Some(requested) = params.get("protocolVersion").and_then(Value::as_str) {
        if let Some(&matched) = SUPPORTED_PROTOCOL_VERSIONS
            .iter()
            .find(|&&v| v == requested)
        {
            return matched;
        }
    }
    SUPPORTED_PROTOCOL_VERSIONS[0]
}

/// Validate optional API key authentication for HTTP `/mcp` and `/api/*` requests.
/// Accepts either `Authorization: Bearer <key>` (case-insensitive scheme) or `X-API-Key: <key>`.
pub fn check_api_key(expected: Option<&str>, headers: &HeaderMap) -> bool {
    let Some(secret) = expected.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };

    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = auth.trim();
        if let Some((scheme, token)) = trimmed.split_once(' ') {
            if scheme.eq_ignore_ascii_case("bearer")
                && constant_time_eq(token.trim().as_bytes(), secret.as_bytes())
            {
                return true;
            }
        }
    }

    if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        if constant_time_eq(key.trim().as_bytes(), secret.as_bytes()) {
            return true;
        }
    }

    false
}

/// Handle a single JSON-RPC 2.0 MCP request. Returns `None` for notifications.
pub async fn handle_rpc(state: &AppState, req: Value) -> Option<Value> {
    if !req.is_object() {
        return Some(error_response(
            Value::Null,
            -32600,
            "Invalid Request: expected JSON object",
        ));
    }

    let id = req.get("id").cloned();
    let method = match req.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return id.map(|id| error_response(id, -32600, "Invalid Request: missing method"));
        }
    };

    // Per JSON-RPC 2.0, any message without an `id` member is a notification and must not
    // receive a response.
    let response_id = id?;

    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": negotiate_protocol_version(&params),
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": "qroute",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tool_call(state, &params).await,
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(val) => json!({
            "jsonrpc": "2.0",
            "id": response_id,
            "result": val
        }),
        Err((code, msg)) => error_response(response_id, code, &msg),
    })
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "route_query",
            "description": "Route a search query through qroute's local pipeline (escape hatches, bangs, regex rules, bookmarks, semantic matching, and optional LLM fallback).",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "The search query to route (e.g. 'tokio-rs/axum' or '!gh rust')."
                    },
                    "allow_llm": {
                        "type": "boolean",
                        "description": "Whether Stage 3 LLM fallback is allowed (default: true)."
                    }
                },
                "required": ["query"]
            }
        },
        {
            "name": "list_routes",
            "description": "List all configured qroute search routes, defaults, and loaded bang/bookmark counts.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "list_history",
            "description": "List recent routed query history from qroute's local SQLite store.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of history items to return (default: 20, max: 200)."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional substring filter on query text."
                    }
                }
            }
        },
        {
            "name": "correct_route",
            "description": "Record a routing correction so future queries match the right route immediately.",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "The query that was misrouted."
                    },
                    "correct_route_id": {
                        "type": "string",
                        "description": "The intended route ID."
                    },
                    "wrong_route_id": {
                        "type": "string",
                        "description": "Optional previous (incorrect) route ID."
                    },
                    "custom_url": {
                        "type": "string",
                        "description": "Optional explicit http:// or https:// target URL override."
                    }
                },
                "required": ["query", "correct_route_id"]
            }
        }
    ])
}

async fn handle_tool_call(state: &AppState, params: &Value) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| (-32602, "Missing tool name".to_string()))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match name {
        "route_query" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (-32602, "Missing required argument 'query'".to_string()))?;
            let allow_llm = args
                .get("allow_llm")
                .and_then(Value::as_bool)
                .unwrap_or(true);

            let cfg = state.cfg.read().await.clone();
            let bookmarks = state.bookmarks.read().await.clone();
            let sem = state.semantic.read().await.clone();
            let trace = route_query(
                query,
                PipelineDeps {
                    cfg: &cfg,
                    store: &state.store,
                    bangs: &state.bangs,
                    bookmarks: &bookmarks,
                    semantic: &sem,
                    llm: &state.llm,
                },
                allow_llm,
            )
            .await;

            let text = serde_json::to_string_pretty(&trace)
                .map_err(|e| (-32603, format!("Serialization error: {e}")))?;
            Ok(tool_ok(text))
        }
        "list_routes" => {
            let cfg = state.cfg.read().await.clone();
            let bookmarks_len = state.bookmarks.read().await.len();
            let payload = json!({
                "routes": cfg.raw.routes,
                "defaults": cfg.raw.defaults,
                "bangs_count": state.bangs.len(),
                "bookmarks_count": bookmarks_len,
            });
            let text = serde_json::to_string_pretty(&payload)
                .map_err(|e| (-32603, format!("Serialization error: {e}")))?;
            Ok(tool_ok(text))
        }
        "list_history" => {
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .min(200) as usize;
            let filter = args
                .get("query")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let store = Arc::clone(&state.store);
            let (items, stats) = tokio::task::spawn_blocking(move || {
                let items = store
                    .search_history(limit, filter.as_deref())
                    .unwrap_or_default();
                let stats = store.stats().ok();
                (items, stats)
            })
            .await
            .map_err(|e| (-32603, format!("Task join error: {e}")))?;
            let payload = json!({
                "items": items,
                "stats": stats,
            });
            let text = serde_json::to_string_pretty(&payload)
                .map_err(|e| (-32603, format!("Serialization error: {e}")))?;
            Ok(tool_ok(text))
        }
        "correct_route" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (-32602, "Missing required argument 'query'".to_string()))?;
            let correct_route_id = args
                .get("correct_route_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    (
                        -32602,
                        "Missing required argument 'correct_route_id'".to_string(),
                    )
                })?;
            let wrong_route_id = args.get("wrong_route_id").and_then(Value::as_str);
            let custom_url = args
                .get("custom_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let cfg = state.cfg.read().await.clone();
            let target_url = if let Some(u) = custom_url {
                let valid = url::Url::parse(u)
                    .map(|parsed| matches!(parsed.scheme(), "http" | "https"))
                    .unwrap_or(false);
                if !valid {
                    return Ok(tool_err(
                        "custom_url must be a valid http:// or https:// URL".to_string(),
                    ));
                }
                u.to_string()
            } else if let Some(route) = cfg.route(correct_route_id) {
                render_url_template(&route.url_template, query, &HashMap::new())
            } else {
                return Ok(tool_err(format!("Unknown route_id '{correct_route_id}'")));
            };

            let store = Arc::clone(&state.store);
            let query_owned = query.to_string();
            let wrong_owned = wrong_route_id.map(ToString::to_string);
            let correct_owned = correct_route_id.to_string();
            let target_owned = target_url.clone();
            let record_res = tokio::task::spawn_blocking(move || {
                store.record_correction(
                    &query_owned,
                    wrong_owned.as_deref(),
                    &correct_owned,
                    &target_owned,
                )
            })
            .await
            .map_err(|e| (-32603, format!("Task join error: {e}")))?;
            if let Err(e) = record_res {
                return Ok(tool_err(e.to_string()));
            }

            {
                let current = state.semantic.read().await.clone();
                let updated = Arc::new(
                    current.clone_with_exemplar(correct_route_id.to_string(), query.to_lowercase()),
                );
                let mut guard = state.semantic.write().await;
                *guard = updated;
            }

            let payload = json!({
                "ok": true,
                "query": query,
                "correct_route_id": correct_route_id,
                "target_url": target_url,
            });
            let text = serde_json::to_string_pretty(&payload)
                .map_err(|e| (-32603, format!("Serialization error: {e}")))?;
            Ok(tool_ok(text))
        }
        other => Err((-32602, format!("Unknown tool: {other}"))),
    }
}

fn tool_ok(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

#[derive(Debug, PartialEq, Eq)]
enum BoundedLine {
    Line(Vec<u8>),
    TooLong,
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<BoundedLine>> {
    let mut out = Vec::new();
    let mut too_long = false;

    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            if out.is_empty() && !too_long {
                return Ok(None);
            }
            return Ok(Some(if too_long {
                BoundedLine::TooLong
            } else {
                BoundedLine::Line(out)
            }));
        }

        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let chunk = &buf[..pos];
            if !too_long {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    too_long = true;
                    out.clear();
                } else {
                    out.extend_from_slice(chunk);
                }
            }
            reader.consume(pos + 1);
            return Ok(Some(if too_long {
                BoundedLine::TooLong
            } else {
                BoundedLine::Line(out)
            }));
        }

        let chunk_len = buf.len();
        if !too_long {
            if out.len().saturating_add(chunk_len) > max_bytes {
                too_long = true;
                out.clear();
            } else {
                out.extend_from_slice(buf);
            }
        }
        reader.consume(chunk_len);
    }
}

/// Run the MCP server over line-delimited JSON-RPC on stdio.
pub async fn run_stdio(state: AppState) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut reader = BufReader::new(stdin);

    while let Some(entry) = read_bounded_line(&mut reader, MAX_STDIO_LINE_BYTES).await? {
        let response = match entry {
            BoundedLine::TooLong => Some(error_response(
                Value::Null,
                -32600,
                &format!(
                    "Invalid Request: line exceeds maximum size of {} bytes",
                    MAX_STDIO_LINE_BYTES
                ),
            )),
            BoundedLine::Line(bytes) => match String::from_utf8(bytes) {
                Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Value>(trimmed) {
                        Ok(req) => handle_rpc(&state, req).await,
                        Err(e) => Some(error_response(
                            Value::Null,
                            -32700,
                            &format!("Parse error: {e}"),
                        )),
                    }
                }
                Err(e) => Some(error_response(
                    Value::Null,
                    -32700,
                    &format!("Parse error: invalid UTF-8: {e}"),
                )),
            },
        };

        if let Some(resp) = response {
            let mut serialized = serde_json::to_string(&resp)?;
            serialized.push('\n');
            stdout.write_all(serialized.as_bytes()).await?;
            stdout.flush().await?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CompiledConfig, Config};
    use crate::importers::bangs::BangMap;
    use crate::pipeline::stage2_embed::SemanticIndex;
    use crate::pipeline::stage3_llm::LlmClient;
    use crate::store::Store;
    use axum::http::HeaderValue;
    use std::path::PathBuf;
    use tokio::sync::RwLock;

    fn test_state() -> AppState {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let compiled = Arc::new(CompiledConfig::compile(Config::default()).unwrap());
        let tmp = std::env::temp_dir().join(format!(
            "qroute_mcp_test_{}_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            seq
        ));
        let store = Arc::new(Store::open(&tmp).unwrap());
        let _ = std::fs::remove_file(&tmp);
        let bangs = Arc::new(BangMap::load_with_builtins(std::path::Path::new(
            "/nonexistent-bangs.json",
        )));
        let semantic = Arc::new(SemanticIndex::build(&compiled, &[]));
        AppState {
            config_path: PathBuf::from("test-config.toml"),
            cfg: Arc::new(RwLock::new(compiled)),
            store,
            bangs,
            bookmarks: Arc::new(RwLock::new(Arc::new(Vec::new()))),
            semantic: Arc::new(RwLock::new(semantic)),
            llm: Arc::new(LlmClient::new()),
            api_key: None,
        }
    }

    #[tokio::test]
    async fn mcp_initialize_and_tools_list() {
        let state = test_state();

        let init = handle_rpc(
            &state,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "qroute");

        let list = handle_rpc(
            &state,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        )
        .await
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "route_query"));
        assert!(tools.iter().any(|t| t["name"] == "list_routes"));

        let notif = handle_rpc(
            &state,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
        assert!(notif.is_none());
    }

    #[tokio::test]
    async fn mcp_route_query_tool() {
        let state = test_state();
        let resp = handle_rpc(
            &state,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "route_query",
                    "arguments": { "query": "tokio-rs/axum", "allow_llm": false }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(resp["result"]["isError"], false);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("github.com/tokio-rs/axum"));
    }

    #[test]
    fn api_key_validation_accepts_bearer_and_header() {
        let mut headers = HeaderMap::new();
        assert!(check_api_key(None, &headers));
        assert!(!check_api_key(Some("secret-123"), &headers));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer secret-123"),
        );
        assert!(check_api_key(Some("secret-123"), &headers));
        assert!(!check_api_key(Some("secret-124"), &headers));
        assert!(!check_api_key(Some("secret-1234"), &headers));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("BEARER secret-123"),
        );
        assert!(check_api_key(Some("secret-123"), &headers));

        headers.clear();
        headers.insert("x-api-key", HeaderValue::from_static("secret-123"));
        assert!(check_api_key(Some("secret-123"), &headers));
        assert!(!check_api_key(Some("wrong"), &headers));
    }

    #[tokio::test]
    async fn mcp_negotiates_protocol_version() {
        let state = test_state();

        for supported in ["2025-06-18", "2025-03-26", "2024-11-05"] {
            let resp = handle_rpc(
                &state,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": { "protocolVersion": supported }
                }),
            )
            .await
            .unwrap();
            assert_eq!(resp["result"]["protocolVersion"], supported);
        }

        let fallback = handle_rpc(
            &state,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": { "protocolVersion": "2099-01-01" }
            }),
        )
        .await
        .unwrap();
        assert_eq!(fallback["result"]["protocolVersion"], "2025-06-18");
    }

    #[tokio::test]
    async fn mcp_treats_any_message_without_id_as_notification() {
        let state = test_state();

        for method in [
            "notifications/initialized",
            "ping",
            "custom/event",
            "tools/list",
        ] {
            let resp = handle_rpc(&state, json!({ "jsonrpc": "2.0", "method": method })).await;
            assert!(
                resp.is_none(),
                "expected notification without id for method {method} to return None"
            );
        }
    }

    #[tokio::test]
    async fn mcp_tools_declare_annotations() {
        let state = test_state();
        let list = handle_rpc(
            &state,
            json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": {} }),
        )
        .await
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);

        for tool in tools {
            let ann = tool["annotations"]
                .as_object()
                .expect("tool missing annotations");
            assert!(ann.contains_key("readOnlyHint"));
            assert!(ann.contains_key("destructiveHint"));
            assert!(ann.contains_key("idempotentHint"));
            assert!(ann.contains_key("openWorldHint"));
        }

        let route_query = tools.iter().find(|t| t["name"] == "route_query").unwrap();
        assert_eq!(route_query["annotations"]["readOnlyHint"], true);
        assert_eq!(route_query["annotations"]["openWorldHint"], true);

        let correct_route = tools.iter().find(|t| t["name"] == "correct_route").unwrap();
        assert_eq!(correct_route["annotations"]["readOnlyHint"], false);
        assert_eq!(correct_route["annotations"]["destructiveHint"], false);
        assert_eq!(correct_route["annotations"]["idempotentHint"], true);
        assert_eq!(correct_route["annotations"]["openWorldHint"], false);
    }

    #[tokio::test]
    async fn read_bounded_line_caps_oversized_lines() {
        let input = b"short\n0123456789abcdef\nok\n";
        let mut reader = BufReader::new(&input[..]);

        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            Some(BoundedLine::Line(b"short".to_vec()))
        );
        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            Some(BoundedLine::TooLong)
        );
        assert_eq!(
            read_bounded_line(&mut reader, 8).await.unwrap(),
            Some(BoundedLine::Line(b"ok".to_vec()))
        );
        assert_eq!(read_bounded_line(&mut reader, 8).await.unwrap(), None);
    }
}
