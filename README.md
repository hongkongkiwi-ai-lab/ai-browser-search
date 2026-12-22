# qroute

A zero-hosting, single-binary local smart search router written in Rust. Point your browser's custom search engine to `http://127.0.0.1:4190/?q=%s` and get instant deterministic routing, local fuzzy bookmark matching, privacy firewall protection, offline semantic matching, optional ultra-fast LLM fallback, and an embedded Inspector Web UI.

## Features

- **Zero Hosting Required** — Runs as a single local Rust binary with SQLite (bundled, WAL mode) and an embedded dashboard (`rust-embed`). No Node, no Docker, no cloud server.
- **Stage 0 — Escape Hatches & Bangs Anywhere (<1 ms)**
  - `\query` forces default web search.
  - `query?` forces default AI chat.
  - `!gh rust` or `rust !gh` matches configured routes and imported DDG/Unduck bangs anywhere at the start or end of a query.
  - Direct URLs (`https://...`), `localhost:*`, `127.0.0.1:*`, and configured local TLDs (`.local`, `.internal`, `.lan`, `.ts.net`) pass straight through.
- **Stage 1 — Rules, Regex, Cache & Read-Only Bookmarks (<2 ms)**
  - SQLite exact/correction cache.
  - Regex routes with named capture groups (e.g., `owner/repo` → GitHub, `ENG-123` → Linear).
  - Trovu-style multi-arg templates (`{1}`, `{2}`, `{rest}`, e.g., `!tr en ja hello world` → DeepL).
  - Read-only browser bookmark indexing for Chrome, Arc, Brave, Edge, and Firefox (`places.sqlite` snapshot copy — never modifies browser files).
- **Privacy Firewall**
  - Detects API keys (`sk-...`, `ghp_...`, `AKIA...`, `xox...`, `AIza...`), JWTs, bearer tokens, emails, private IPv4 ranges, SSN/card patterns, private key headers, custom regexes, local-only domains, and high-entropy tokens via Shannon entropy.
  - Blocks sensitive queries from ever leaving the machine to a cloud LLM.
- **Stage 2 — Local Semantic Router**
  - Zero-download hashed word + char n-gram cosine similarity vector index built in by default (matches route descriptions, `examples[]`, and user corrections offline).
  - Optional native ONNX runtime (`--features semantic` with `bge-small-en-v1.5` or `all-MiniLM-L6-v2` via `qroute model pull`).
- **Stage 3 — Optional Ultra-Fast LLM Fallback**
  - Persistent HTTP/2 client with TLS keep-alive and hard timeout (default `250 ms`).
  - Supports Groq, Cerebras, Gemini Flash-Lite, any OpenAI-compatible endpoint, or local Ollama (`http://127.0.0.1:11434`).
  - Strict JSON schema (`{ route_id, rewritten_query, params, confidence }`) with recent user corrections injected as few-shot examples.
  - Safe fallback to default web search on missing key, timeout, error, or low confidence.
- **Correction & Learning Loop**
  - One-click **Fix** in the Web UI (`http://127.0.0.1:4190/`) or `qroute fix <route_id>` updates Stage 1 exact cache, Stage 2 semantic exemplars, and Stage 3 few-shot history immediately.
- **Single Config File with Hot-Reload**
  - `~/.config/qroute/config.toml` (auto-created on first run, live-reloaded on save).

## Quick Start

```bash
cargo build --release
./target/release/qroute serve
```

Or install it as a background login daemon:

```bash
# macOS (launchd), Linux (systemd --user), or Windows (schtasks)
qroute install
```

Check health and browser URLs:

```bash
qroute doctor
```

## Browser Setup

| Setting | URL |
| --- | --- |
| Search URL | `http://127.0.0.1:4190/?q=%s` |
| Suggestions URL (OpenSearch) | `http://127.0.0.1:4190/suggest?q=%s` |
| OpenSearch XML | `http://127.0.0.1:4190/opensearch.xml` |
| Inspector & Config UI | `http://127.0.0.1:4190/` |

- **Chrome / Arc / Brave / Edge:** Settings → Search engine → Manage search engines → Add → paste the Search URL and Suggestions URL → Make default.
- **Firefox:** Register via OpenSearch or custom search engine policy.
- **Safari:** Safari does not allow custom default search engines natively; use Chrome/Arc/Brave/Firefox or a Safari redirect extension.

## CLI Reference

```bash
qroute serve [--bind 127.0.0.1] [--port 4190]
qroute install [--bind 127.0.0.1] [--port 4190]
qroute uninstall
qroute test "tokio-rs/axum" [--json] [--no-llm]
qroute fix github [--query "tokio repo"]
qroute history [--limit 20]
qroute doctor
qroute config init|path|check
qroute import bangs path/to/bangs.json
qroute import bookmarks
qroute import raycast path/to/quicklinks.json [--write]
qroute model pull [--model bge-small-en-v1.5]
```

## Optional Native ONNX Semantic Tier

```bash
qroute model pull --model bge-small-en-v1.5
cargo build --release --features semantic
```

## Enabling Stage 3 LLM Routing

Set your API key environment variable and `qroute` automatically picks it up:

```bash
export GROQ_API_KEY=...        # default provider = "groq" (llama-3.1-8b-instant)
# or CEREBRAS_API_KEY / GEMINI_API_KEY / OPENAI_API_KEY
```

Or switch to local Ollama in `~/.config/qroute/config.toml`:

```toml
[defaults]
ai_tier = "local"

[llm]
provider = "ollama"
model = "qwen2.5:1.5b"
```

## Cross-Device Access (Optional)

Run `qroute serve --bind <tailscale-ip> --port 4190` to share your single local router privately across your own Tailscale devices with zero public hosting.

## License

MIT
