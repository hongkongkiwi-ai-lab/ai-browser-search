# Contributing

Thanks for contributing to `qroute`!

## Setup

Use `rustup` with the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml):

```sh
rustup show
```

Optional tools used by [`justfile`](justfile):

- [`just`](https://github.com/casey/just)
- [`cargo-audit`](https://github.com/rustsec/rustsec/tree/main/cargo-audit)
- [`actionlint`](https://github.com/rhysd/actionlint) and [`shellcheck`](https://github.com/koalaman/shellcheck)

Or enter the reproducible Nix dev shell:

```sh
nix develop
```

## Checks Before Opening a Pull Request

Run the full check suite:

```sh
just check
```

Or run the commands directly:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all --locked
cargo check --features semantic --locked
```

If you modify `.github/workflows/` or `docker/apple-container.sh`, run:

```sh
just check-workflows
```

## Guidelines

- Keep changes focused and well-tested. Unit tests for pipeline stages, privacy
  rules, importers, and store operations belong in the relevant module under
  `src/`.
- Never commit real API keys, browser bookmark dumps, SQLite state files, or
  personal paths in code, fixtures, tests, or pull requests.
- Keep `unsafe_code = "forbid"` intact.
- Update `CHANGELOG.md` under `[Unreleased]` for user-visible changes.
- Update `README.md` if CLI flags, config keys, HTTP endpoints, or browser setup
  steps change.
- Sign all commits (required by branch protection on `main`).
