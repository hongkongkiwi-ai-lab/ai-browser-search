# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Repository tooling, CI/CD, and packaging parity with `cookie-bridge`:
  `.editorconfig`, `.rustfmt.toml`, `rust-toolchain.toml`, `.dockerignore`,
  `justfile`, `flake.nix`, `LICENSE`, `CODE_OF_CONDUCT.md`, `SECURITY.md`,
  `CONTRIBUTING.md`, GitHub issue/PR templates, `CODEOWNERS`, Dependabot config,
  security audit, Dependabot auto-merge, signed-commit enforcement, release
  workflow (binaries, GHCR multi-arch container, nFPM `.deb`/`.rpm`, Windows
  `.zip`, crates.io/Winget/Homebrew hooks), `Containerfile`,
  `docker/Dockerfile.prebuilt`, `docker/apple-container.sh`, and `packaging/`
  manifests (nFPM, AUR, Scoop).
- SVG branding and documentation diagrams (`assets/banner.svg`,
  `assets/logo.svg`, `assets/architecture.svg`) and expanded `README.md`.
- `[lints.rust] unsafe_code = "forbid"` and crates.io/binstall metadata in
  `Cargo.toml`.

### Fixed

- Upgraded `rusqlite` from `0.33` to `0.41` to resolve `RUSTSEC-2026-0459`
  (`libsqlite3-sys` CVE-2026-119375).
- Updated the optional `semantic` feature (`ort` `2.0.0-rc.15` API) in
  `src/pipeline/stage2_embed.rs` and removed the unused `ndarray` dependency.

## [0.1.0] - 2026-12-22

### Added

- Zero-hosting single-binary local smart search router (`qroute`) with bundled
  SQLite (WAL mode) and embedded Inspector Web UI (`rust-embed`).
- **Stage 0 — Escape hatches & bangs anywhere (<1 ms)**: `\query`, `query?`,
  start/end bangs (`!gh rust`, `rust !gh`), direct URLs, `localhost`, and
  configured local TLDs.
- **Stage 1 — Rules, regex, cache & read-only bookmarks (<2 ms)**: SQLite
  exact/correction cache, named-group regex routes, Trovu-style multi-arg
  templates (`{1}`, `{2}`, `{rest}`), and read-only Chrome/Arc/Brave/Edge/Firefox
  bookmark indexing with WAL/SHM snapshot support and file-watcher reload.
- **Privacy firewall**: Detects API keys, JWTs, bearer tokens, emails, private
  IPv4s, Luhn-checked card patterns, SSNs, private key headers, custom regexes,
  local-only domains, and high-entropy tokens; redacts blocked queries from
  history and blocks cloud LLM calls.
- **Stage 2 — Local semantic router**: Built-in hashed word + char n-gram cosine
  similarity index plus optional native ONNX embedding tier (`--features semantic`).
- **Stage 3 — Ultra-fast LLM fallback**: Persistent HTTP/2 client supporting
  Groq, Cerebras, Gemini Flash-Lite, OpenAI-compatible endpoints, and local
  Ollama with strict JSON parsing, timeout guard, and recent corrections as
  few-shot examples.
- **Embedded Inspector Web UI & MV3 extension**: Live trace viewer, history
  search/filter, route CRUD, hot-reloading TOML config editor (with masked API
  key handling), one-click correction loop, and `Alt+R` browser extension.
- **Cross-platform daemon & CLI**: `serve`, `install`/`uninstall` (launchd,
  `systemd --user`, `schtasks`), `test`, `fix`, `history`, `doctor`, `config`,
  `import bangs|bookmarks|raycast`, and `model pull`.
- **Security hardening**: Loopback `Host` (DNS rebinding) and `Origin` (CSRF)
  middleware, strict `URL`-parsed `is_local()` check, `0600` config/DB file
  permissions on Unix, atomic temp-file writes for config and model downloads,
  escaped UI rendering with delegated event handlers, and SHA-256 verification.
- Unit tests, golden routing evaluation harness, and GitHub Actions CI.
