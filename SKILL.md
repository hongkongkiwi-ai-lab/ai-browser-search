---
name: qroute
description: Local smart search router (ai-browser-search) exposing deterministic bang/regex/bookmark routing, local semantic matching, privacy firewall, and optional LLM fallback via CLI, HTTP server, and MCP.
---

Check `qroute --version` before use. All state stays local (`~/.config/qroute/config.toml` and `~/.local/share/qroute/state.db` unless overridden with `--config` / `--db`).

## CLI Usage

- Dry-run a query through the routing pipeline with stage timings:
  `qroute test "tokio-rs/axum" [--json] [--no-llm]`
- Correct a misrouted query (updates Stage 1 cache, Stage 2 exemplars, and Stage 3 few-shot history):
  `qroute fix <route_id> [--query "tokio repo"]`
- Inspect recent routed query history:
  `qroute history [--limit 20]`
- Check daemon health, config, bookmarks, and LLM connectivity:
  `qroute doctor`
- Run the local HTTP routing server, Inspector UI, and Streamable HTTP `/mcp` endpoint:
  `qroute serve [--bind 127.0.0.1] [--port 4190] [--api-key <secret>]`
- Run the MCP server over stdio:
  `qroute mcp`
- Manage config, imports, and local ONNX embedding models:
  `qroute config init|path|check`
  `qroute import bangs <file> | bookmarks | raycast <file> [--write]`
  `qroute model pull [--model bge-small-en-v1.5]`
- Manage background daemon:
  `qroute install [--bind 127.0.0.1] [--port 4190]` / `qroute uninstall`

Global flags: `--config <path>`, `--db <path>`, `--proxy <URL>`, `--no-proxy <LIST>`.

## MCP Server Usage

- **Stdio:** `qroute mcp` (JSON-RPC 2.0 over `stdin`/`stdout`; logs go to `stderr`).
- **Streamable HTTP:** `qroute serve --host 127.0.0.1 --port 4190 [--api-key <secret>]` exposes `POST /mcp` (authenticated via `Authorization: Bearer <key>` or `X-API-Key: <key>` when `--api-key` or `MCP_API_KEY` is set) and `GET /health`.

Exposed MCP tools:
- `route_query(query, allow_llm?)` — route a search query through the local pipeline and return the full trace and target URL.
- `list_routes()` — list configured routes, defaults, and loaded bang/bookmark counts.
- `list_history(limit?, query?)` — list recent routed query history (default 20, max 200) with optional substring filter.
- `correct_route(query, correct_route_id, wrong_route_id?, custom_url?)` — record a routing correction so future matching queries resolve immediately.

## Privacy & Safety

- Sensitive inputs (API keys, JWTs, bearer tokens, emails, private IPs, SSNs, card numbers, local domains, high-entropy tokens) are blocked by the privacy firewall before any Stage 3 LLM call and redacted in history.
- Use `--no-llm` (CLI) or `allow_llm: false` (MCP) when purely offline deterministic + local semantic routing is required.
