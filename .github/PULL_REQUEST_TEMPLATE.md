## Summary

<!-- Briefly describe what this PR changes and why. -->

## Related Issue

<!-- Link any related issues, e.g. Closes #123 -->

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Pipeline stage / routing / privacy firewall change
- [ ] Importer (bangs, bookmarks, Raycast) or daemon change
- [ ] Web UI or MV3 extension change
- [ ] Packaging / CI / tooling
- [ ] Documentation
- [ ] Refactor / tests

## Security & Privacy Check

- [ ] No real API keys, search history, browser bookmark databases, or personal paths are included in code, fixtures, tests, or PR descriptions.
- [ ] Loopback `Host`/`Origin` checks, privacy firewall redaction, and `unsafe_code = "forbid"` remain intact.
- [ ] Tests do not make live network calls to external LLM APIs or modify real browser profiles.

## Verification

Run `just check` (or the individual commands below) and check what you ran:

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --all-targets --locked -- -D warnings`
- [ ] `cargo test --all --locked`
- [ ] `cargo check --features semantic --locked` (if touching semantic code or deps)
- [ ] `just check-workflows` (if modifying `.github/workflows/` or `docker/apple-container.sh`)

## Checklist

- [ ] Added or updated unit/golden tests as appropriate.
- [ ] Updated `CHANGELOG.md` for user-visible changes.
- [ ] Updated `README.md` if CLI flags, config keys, HTTP endpoints, or browser setup changed.
- [ ] All commits are signed (required by branch protection on `main`).
