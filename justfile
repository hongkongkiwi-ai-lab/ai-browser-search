set shell := ["bash", "-uc"]
set dotenv-load := false

# Run the full check suite.
default: check

# Format all Rust code.
fmt:
    cargo fmt --all

# Check formatting without writing.
fmt-check:
    cargo fmt --all -- --check

# Lint every target; warnings are errors.
clippy:
    cargo clippy --all-targets --locked -- -D warnings

# Run the test suite.
test:
    cargo test --all --locked

# Check optional native ONNX semantic embedding feature.
check-semantic:
    cargo check --features semantic --locked

# Format check, clippy, and tests.
check: fmt-check clippy test

# Audit dependencies for known vulnerabilities.
audit:
    @if command -v cargo-audit >/dev/null 2>&1; then cargo audit; else echo "cargo-audit is not installed; skipping (cargo install cargo-audit)"; fi

# Build the debug binary.
build:
    cargo build --locked

# Build the release binary.
release:
    cargo build --release --locked

# Build the API documentation.
doc:
    cargo doc --no-deps --locked

# Install the current checkout.
install:
    cargo install --path . --locked

# Lint GitHub Actions workflows and shell scripts.
check-workflows:
    actionlint
    shellcheck docker/apple-container.sh
