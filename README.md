<div align="center">
  <p>
    <img src="assets/banner.svg" alt="qroute — Zero-hosting single-binary local smart search router" width="100%" />
  </p>

  <h1>qroute</h1>

  <p>
    <strong>Type a repository, issue number or question into your address bar. qroute picks a destination on your machine, with an optional model for ambiguous searches.</strong>
  </p>

  <p>
    <a href="https://github.com/hongkongkiwi-ai-lab/ai-browser-search/actions/workflows/ci.yml"><img src="https://github.com/hongkongkiwi-ai-lab/ai-browser-search/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/hongkongkiwi-ai-lab/ai-browser-search/releases/latest"><img src="https://img.shields.io/github/v/release/hongkongkiwi-ai-lab/ai-browser-search?style=flat-square&color=10b981" alt="Release" /></a>
    <a href="https://github.com/hongkongkiwi-ai-lab/ai-browser-search/pkgs/container/ai-browser-search"><img src="https://img.shields.io/badge/ghcr.io-container-2496ed?style=flat-square&logo=docker&logoColor=white" alt="GHCR Container" /></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-stable-10b981?style=flat-square&logo=rust&logoColor=white" alt="Rust" /></a>
    <a href="SECURITY.md"><img src="https://img.shields.io/badge/unsafe_code-forbid-38bdf8?style=flat-square" alt="No Unsafe Rust" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-0e9488?style=flat-square" alt="License: MIT" /></a>
  </p>

  <p>
    <a href="#install">Install</a> ·
    <a href="#quick-start">First search</a> ·
    <a href="#browser-setup">Browser setup</a> ·
    <a href="#cli-reference">Commands</a> ·
    <a href="#security--privacy">Privacy</a>
  </p>
</div>

| Type in the address bar | Where it goes |
| --- | --- |
| `tokio-rs/axum` | The matching repository on GitHub |
| `!gh rust` | A GitHub search for Rust |
| `localhost:3000` | Directly to your local server |
| `why is this borrow invalid?` | Your configured AI chat destination |

Try `qroute test "tokio-rs/axum" --no-llm` to inspect a routing decision before changing your browser settings.

## Why qroute?

The router listens on `127.0.0.1:4190`. Its Rust binary includes SQLite and an inspector where you can see why a rule matched and correct the destination.

- **Zero Hosting Required** — No Node, no Docker, no cloud server. Bundled SQLite (WAL mode) + embedded dashboard via `rust-embed`.
- **Stage 0 — Escape Hatches & Bangs Anywhere (`<1 ms`)** — `\query` forces default web search, `query?` forces default AI chat, `!gh rust` or `rust !gh` matches configured routes and imported DDG/Unduck bangs anywhere at the start or end, and direct URLs (`https://...`, `localhost:*`, `.local`, `.internal`, `.lan`, `.ts.net`) pass straight through.
- **Stage 1 — Rules, Regex, Cache & Read-Only Bookmarks (`<2 ms`)** — Exact/correction cache, named-group regex routes (`owner/repo` → GitHub, `ENG-123` → Linear), Trovu-style multi-arg templates (`{1}`, `{2}`, `{rest}`), and live-watched read-only bookmark indexing for Chrome, Arc, Brave, Edge, and Firefox.
- **Privacy Firewall Before Cloud Calls** — Detects API keys (`sk-...`, `ghp_...`, `AKIA...`, `xox...`, `AIza...`), JWTs, bearer tokens, emails, private IPv4s, SSNs, Luhn-checked card patterns, private key headers, custom regexes, local-only domains, and high-entropy tokens via Shannon entropy. Blocked queries are redacted in history and never leave the machine.
- **Stage 2 — Local Semantic Router** — Built-in offline hashed word + char n-gram cosine similarity index, with an optional native ONNX runtime (`--features semantic` with `bge-small-en-v1.5` or `all-MiniLM-L6-v2`).
- **Stage 3 — Optional Ultra-Fast LLM Fallback** — Persistent HTTP/2 client with TLS keep-alive and hard timeout (default `250 ms`) supporting Groq, Cerebras, Gemini Flash-Lite, any OpenAI-compatible endpoint, or local Ollama.
- **One-Click Learning Loop** — Fix any misrouted query from the Inspector Web UI (`http://127.0.0.1:4190/`), the MV3 extension (`Alt+R`), or `qroute fix <route_id>` to update Stage 1 cache, Stage 2 exemplars, and Stage 3 few-shot history immediately.
- **Memory-Safe & Hardened** — Enforces `[lints.rust] unsafe_code = "forbid"`, loopback `Host` (DNS rebinding) and `Origin` (CSRF) checks, `0600` config/DB permissions on Unix, and atomic writes.

## How It Works

<p align="center">
  <img src="assets/architecture.svg" alt="qroute architecture and privacy boundary diagram" width="100%" />
</p>

Every query sent to `http://127.0.0.1:4190/?q=%s` flows through deterministic local stages first and only reaches Stage 3 if it passes the privacy firewall and `defaults.ai_tier` allows it. Responses return `307 Temporary Redirect` with diagnostic headers (`X-Route-Stage`, `X-Route-Id`, `X-Route-Us`, `X-Privacy-Blocked`).

## Install

### From Source (Recommended Today)

```bash
git clone https://github.com/hongkongkiwi-ai-lab/ai-browser-search.git
cd ai-browser-search
cargo build --release --locked
cargo install --path . --locked
```

### Optional Native ONNX Semantic Tier

```bash
qroute model pull --model bge-small-en-v1.5
cargo build --release --locked --features semantic
```

### Release Channels (Activated on Tagged Releases)

The release workflow in [`.github/workflows/release.yml`](.github/workflows/release.yml) publishes prebuilt artifacts on each `v*` tag:

| Channel | Command |
| --- | --- |
| **Homebrew (macOS/Linux)** | `brew install hongkongkiwi-ai-lab/tap/qroute` |
| **Cargo Binstall** | `cargo binstall qroute` *(once `v*` release is published)* |
| **Cargo / crates.io** | `cargo install qroute --locked` *(once `CARGO_REGISTRY_TOKEN` is configured)* |
| **Debian / Ubuntu (`.deb`)** | `sudo apt install ./qroute_<version>_*.deb` |
| **Fedora / RHEL / openSUSE (`.rpm`)** | `sudo dnf install ./qroute-<version>-1.*.rpm` |
| **Arch Linux (AUR)** | See [`packaging/aur/PKGBUILD`](packaging/aur/PKGBUILD) |
| **Windows (Scoop / ZIP)** | See [`packaging/scoop/qroute.json`](packaging/scoop/qroute.json) |
| **Nix Flake** | `nix run github:hongkongkiwi-ai-lab/ai-browser-search -- --version` |
| **Docker** | `docker run --rm -p 127.0.0.1:4190:4190 ghcr.io/hongkongkiwi-ai-lab/ai-browser-search:latest serve --bind 0.0.0.0 --port 4190` |
| **Apple Containers (macOS 26+)** | `./docker/apple-container.sh serve` |

## Quick Start

Start the server in the foreground:

```bash
qroute serve
```

Or install it as a background login daemon (macOS `launchd`, Linux `systemd --user`, or Windows `schtasks`):

```bash
qroute install
```

Verify config, routes, bookmarks, LLM status, and health:

```bash
qroute doctor
```

Dry-run a query through the routing pipeline without redirecting:

```bash
qroute test "tokio-rs/axum"
qroute test "why is rust borrow checker rejecting mutable ref" --json --no-llm
```

## Browser Setup

| Setting | URL |
| --- | --- |
| Search URL | `http://127.0.0.1:4190/?q=%s` |
| Suggestions URL (OpenSearch) | `http://127.0.0.1:4190/suggest?q=%s` |
| OpenSearch XML | `http://127.0.0.1:4190/opensearch.xml` |
| Inspector & Config UI | `http://127.0.0.1:4190/` |

- **Chrome / Arc / Brave / Edge:** Settings → Search engine → Manage search engines → Add → paste the Search URL and Suggestions URL → Make default.
- **Firefox:** Register via OpenSearch (`/opensearch.xml`) or custom search engine policy.
- **Safari:** Safari does not support custom default search engines natively; use Chrome/Arc/Brave/Firefox or a Safari redirect extension.

### Companion MV3 Extension (`Alt+R`)

Load the unpacked extension in [`extension/`](extension/) to jump directly to the Inspector for your last routed query with `Alt+R`. See [`extension/README.md`](extension/README.md) for setup steps.

## CLI Reference

```bash
qroute serve [--bind/--host 127.0.0.1] [--port 4190] [--api-key <secret>]
qroute mcp
qroute install [--bind 127.0.0.1] [--port 4190]
qroute uninstall
qroute test "tokio-rs/axum" [--json] [--no-llm]
qroute fix <route_id> [--query "tokio repo"]
qroute history [--limit 20]
qroute doctor
qroute config init|path|check
qroute import bangs path/to/bangs.json
qroute import bookmarks
qroute import raycast path/to/quicklinks.json [--write]
qroute model pull [--model bge-small-en-v1.5]
```

Global flags:

- `--config <path>` — Override `config.toml` path (default: `~/.config/qroute/config.toml`)
- `--db <path>` — Override SQLite `state.db` path (default: `~/.local/share/qroute/state.db`)
- `--proxy <URL>` — Route outbound HTTP/HTTPS/SOCKS requests through this proxy URL (overrides all proxy environment variables)
- `--no-proxy <LIST>` — Comma-separated hosts/CIDRs to bypass the proxy (overrides `NO_PROXY`/`no_proxy`)

## Hosting Modes

`qroute` supports CLI, MCP stdio, MCP Streamable HTTP, Docker, and Apple Container modes:

- **CLI:** Run one-off queries and administration (`qroute test "tokio-rs/axum" --json`, `qroute history`, `qroute fix`, `qroute doctor`).
- **MCP stdio:** Run `qroute mcp` to expose `route_query`, `list_routes`, `list_history`, and `correct_route` over line-delimited JSON-RPC 2.0 on `stdin`/`stdout` (all logs and warnings go to `stderr`).
- **MCP Streamable HTTP + Health:** Run `qroute serve --host 127.0.0.1 --port 4190 [--api-key <secret>]` (or set `MCP_API_KEY`). Exposes:
  - `POST /mcp` — Streamable HTTP JSON-RPC 2.0 MCP endpoint (when `--api-key` / `MCP_API_KEY` is set, requires `Authorization: Bearer <key>` or `X-API-Key: <key>`).
  - `GET /health` — JSON health check endpoint (status, version, counts, LLM/semantic status).
- **Docker (multi-arch OCI `Dockerfile` / `Containerfile`):**
  ```bash
  docker build -t qroute .
  docker run --rm -p 4190:4190 -e MCP_API_KEY=secret qroute serve --host 0.0.0.0 --port 4190
  ```
- **Apple Container (macOS 26+):**
  ```bash
  container build -t qroute .
  container run --rm -p 4190:4190 -e MCP_API_KEY=secret qroute serve --host 0.0.0.0 --port 4190
  # Or use the helper script:
  ./docker/apple-container.sh build
  ./docker/apple-container.sh serve --api-key secret
  ```

## Proxy Configuration

Outbound HTTP/HTTPS/SOCKS requests (Stage 3 LLM providers, `qroute model pull`, and `qroute doctor` health probes) support unified proxy configuration across CLI, MCP stdio, HTTP server, Docker, and Apple Container modes.

**Precedence (highest to lowest):**
1. CLI flags: `--proxy <URL>` and `--no-proxy <LIST>` (override all proxy environment variables).
2. `MCP_PROXY` / `mcp_proxy` (routes all schemes).
3. Standard environment variables: `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `SOCKS_PROXY`, and `NO_PROXY` (case-insensitive; uppercase checked before lowercase).

Supported proxy schemes: `http://`, `https://`, `socks5://`, `socks5h://`, `socks4://`, and `socks4a://` (with optional `user:pass@host:port` credentials).

**Override warning:** If both `--proxy` and any proxy environment variable are set — or both `--no-proxy` and `NO_PROXY`/`no_proxy` are set — `qroute` prints a warning to `stderr` (never `stdout`, keeping MCP stdio framing intact) with any embedded proxy credentials redacted as `***@host:port`.

## Configuration & Environment Variables

`qroute` auto-creates `~/.config/qroute/config.toml` on first run and hot-reloads it on save (including via the Inspector Web UI).

### Enabling Stage 3 LLM Routing

| Environment Variable | Provider | Default Model |
| --- | --- | --- |
| `GROQ_API_KEY` | `groq` (default) | `llama-3.1-8b-instant` |
| `CEREBRAS_API_KEY` | `cerebras` | `llama3.1-8b` |
| `GEMINI_API_KEY` | `gemini` | `gemini-2.0-flash-lite` |
| `OPENAI_API_KEY` | `openai` | `gpt-4o-mini` |

Or run strictly locally with Ollama in `~/.config/qroute/config.toml`:

```toml
[defaults]
ai_tier = "local"

[llm]
provider = "ollama"
model = "qwen2.5:1.5b"
```

### Cross-Device Access (Optional)

Run `qroute serve --bind <tailscale-ip> --port 4190` to share your single local router privately across your Tailscale devices with zero public hosting. Only bind to a private overlay network — the HTTP server does not add built-in authentication.

## Security & Privacy

- **Loopback-only by default** with `Host` (DNS rebinding) and `Origin` (CSRF) middleware on mutating `/api/*` endpoints.
- **Privacy firewall** blocks sensitive queries before any Stage 3 cloud LLM call and redacts them before writing to `state.db`.
- **Masked API keys** — `GET /api/config` replaces `llm.api_key` with `***REDACTED***`; `PUT /api/config` preserves the stored key if the sentinel is echoed back.
- **Read-only bookmarks** — Copies Firefox `places.sqlite` (with WAL/SHM companions) to a temp snapshot before reading; never modifies browser files.
- **No `unsafe` Rust** — Enforced via `[lints.rust] unsafe_code = "forbid"`.

See [SECURITY.md](SECURITY.md) for the full threat model and private vulnerability reporting instructions.

## Troubleshooting

| Symptom | Resolution |
| --- | --- |
| **Browser cannot reach `127.0.0.1:4190`** | Run `qroute doctor` to confirm the daemon is running. Start it with `qroute serve` or `qroute install`. |
| **Stage 3 LLM always skipped** | Check `qroute doctor` for API key status, `defaults.ai_tier`, and whether the query triggered the privacy firewall (`qroute test "<query>" --json`). |
| **Firefox bookmarks missing or stale** | Ensure Firefox profile directories exist under your default OS path and wait a moment for the file watcher or run `qroute import bookmarks`. |
| **ONNX model falls back to `lexical_vec`** | Verify you compiled with `--features semantic` and ran `qroute model pull --model bge-small-en-v1.5`. |
| **Config reload failed in logs** | Run `qroute config check` to see the TOML syntax or validation error; `qroute` keeps running the last valid config. |

<a id="faq"></a>

## FAQ

<details>
  <summary><strong>Does qroute send my searches to the cloud by default?</strong></summary>
  No. Stage 0, Stage 1, bookmarks, and Stage 2 semantic routing run entirely offline. Stage 3 only calls a cloud LLM if an API key is configured, `defaults.ai_tier` permits cloud calls, and the query passes the privacy firewall. Set `ai_tier = "off"` or `"local"` to guarantee zero cloud calls.
</details>

<details>
  <summary><strong>Will qroute modify or lock my browser bookmarks?</strong></summary>
  No. Chromium bookmark JSON files are opened read-only, and Firefox `places.sqlite` (plus WAL/SHM files) is copied to a temporary snapshot opened with `SQLITE_OPEN_READ_ONLY`.
</details>

<details>
  <summary><strong>How do I fix a query that went to the wrong site?</strong></summary>
  Open `http://127.0.0.1:4190/` (or press `Alt+R` with the MV3 extension), click **Fix** on the query, and pick the right route — or run `qroute fix <route_id> --query "<query>"`. Future searches hit Stage 1 cache immediately and teach Stage 2/3.
</details>

<details>
  <summary><strong>Does qroute work in Docker or Apple Containers?</strong></summary>
  Yes. Use `Containerfile`, `docker/Dockerfile.prebuilt`, or `./docker/apple-container.sh serve` on macOS 26+. Note that container runs only see host browser bookmarks if you mount them explicitly.
</details>

## Development

Use [`just`](justfile) or run the checks directly:

```bash
just check
```

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all --locked
cargo check --features semantic --locked
just check-workflows
```

Or enter the reproducible Nix dev shell with `nix develop`.

Contributions are welcome — please read [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) before opening a pull request, and check [CHANGELOG.md](CHANGELOG.md) for release history.

## License

Released under the [MIT License](LICENSE).
