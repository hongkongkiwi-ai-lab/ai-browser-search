# Security Policy

## Supported Versions

Only the latest release receives security fixes.

## Reporting a Vulnerability

Use GitHub's private vulnerability reporting on this repository:
<https://github.com/hongkongkiwi-ai-lab/ai-browser-search/security/advisories/new>

Do **not** open a public issue containing API keys, raw search history, browser
bookmark databases, local profile paths, or other personal data.

## Threat Model

`qroute` runs a local HTTP search router on loopback (`127.0.0.1:4190`) and
optionally calls an external LLM endpoint for Stage 3 routing. It is designed
around these boundaries:

- **Loopback-only default** — Binds to `127.0.0.1:4190`. Mutating API routes
  validate `Host` (DNS rebinding guard) and `Origin` (CSRF guard) headers when
  bound to loopback.
- **Privacy firewall before Stage 3** — Detects API keys (`sk-...`, `ghp_...`,
  `AKIA...`, `xox...`, `AIza...`), JWTs, bearer tokens, emails, private IPv4
  ranges, SSN/card patterns (with Luhn validation), private key headers,
  local-only domains, custom regexes, and high-entropy tokens via Shannon
  entropy. Blocked queries are redacted before being recorded to `state.db` and
  never sent to cloud LLM providers.
- **No unsafe Rust** — Enforced at compile time with `[lints.rust] unsafe_code = "forbid"`.
- **Read-only browser bookmarks** — Chromium JSON files are read-only and
  Firefox `places.sqlite` (including WAL/SHM companions) is copied to a
  temporary snapshot before opening with `SQLITE_OPEN_READ_ONLY`.
- **Secret redaction in Config API** — `GET /api/config` masks `llm.api_key` as
  `***REDACTED***`, and `PUT /api/config` preserves the existing key when the
  sentinel is returned. On Unix, `config.toml` and `state.db` are written with
  `0600` permissions.
- **Safe URL handling** — Route templates and correction URLs enforce `http://`
  or `https://` schemes, and the Web UI escapes untrusted data and uses
  `data-*` attributes with delegated event handlers.
- **Strict SSRF/loopback check for LLM tier** — `is_local()` parses the endpoint
  URL and checks `host_str()` rather than substring matching.

## Out of Scope / User Responsibilities

- Binding `qroute serve --bind <non-loopback>` exposes the HTTP server without
  built-in authentication. Only bind to a private overlay network such as
  Tailscale where network access control protects the port.
- Cloud LLM providers receive queries that pass the privacy firewall. Set
  `defaults.ai_tier = "local"` or `"off"` if you want strictly offline routing.
