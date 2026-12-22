#!/usr/bin/env bash
# Run or build qroute in an Apple Container (https://github.com/apple/container, macOS 26+).
#
# Usage:
#   docker/apple-container.sh build [--prebuilt <bin-dir>] [--arch arm64|amd64] [--tag <image>]
#   docker/apple-container.sh serve [qroute serve args...]
#   docker/apple-container.sh run [qroute args...]
#   docker/apple-container.sh pull
#
# Environment variables:
#   QROUTE_IMAGE      Image tag (default: ghcr.io/hongkongkiwi-ai-lab/ai-browser-search:latest)
#   QROUTE_CPUS       vCPU count (default: 1)
#   QROUTE_MEMORY     Memory limit (default: 512M)
#   QROUTE_CONFIG_DIR Host config dir to mount (default: ~/.config/qroute)
#   QROUTE_DATA_DIR   Host data dir to mount (default: ~/.local/share/qroute)
#   QROUTE_PORT       Host loopback port to publish on serve (default: 4190)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
IMAGE="${QROUTE_IMAGE:-ghcr.io/hongkongkiwi-ai-lab/ai-browser-search:latest}"
CONFIG_DIR="${QROUTE_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/qroute}"
DATA_DIR="${QROUTE_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/qroute}"
CPUS="${QROUTE_CPUS:-1}"
MEMORY="${QROUTE_MEMORY:-512M}"
PORT="${QROUTE_PORT:-4190}"

require_container_cli() {
  if ! command -v container >/dev/null 2>&1; then
    echo "apple-container.sh: Apple 'container' CLI not found in PATH." >&2
    echo "Install it via: brew install container (requires macOS 26+ on Apple Silicon)." >&2
    exit 1
  fi
}

ensure_system_running() {
  if ! container system status >/dev/null 2>&1; then
    echo "Starting Apple container system service..."
    container system start
  fi
}

run_container() {
  local publish_port="$1"
  shift
  require_container_cli
  ensure_system_running
  mkdir -p "$CONFIG_DIR" "$DATA_DIR"
  local args=(
    run --rm
    -c "$CPUS"
    -m "$MEMORY"
    -v "$CONFIG_DIR:/data/.config/qroute"
    -v "$DATA_DIR:/data/.local/share/qroute"
  )
  if [ "$publish_port" = "1" ]; then
    args+=(-p "127.0.0.1:${PORT}:4190")
  fi
  for var in GROQ_API_KEY CEREBRAS_API_KEY GEMINI_API_KEY OPENAI_API_KEY; do
    if [ -n "${!var:-}" ]; then
      args+=(-e "${var}=${!var}")
    fi
  done
  container "${args[@]}" "$IMAGE" "$@"
}

cmd="${1:-help}"
shift || true

case "$cmd" in
  build)
    prebuilt=""
    arch="arm64"
    build_cpus="${QROUTE_BUILD_CPUS:-4}"
    build_mem="${QROUTE_BUILD_MEMORY:-4G}"
    local_tag="${QROUTE_IMAGE:-qroute:latest}"
    while [ $# -gt 0 ]; do
      case "$1" in
        --prebuilt)
          prebuilt="${2:?--prebuilt requires a directory}"
          shift 2
          ;;
        --arch)
          arch="${2:?--arch requires arm64 or amd64}"
          shift 2
          ;;
        --tag|-t)
          local_tag="${2:?--tag requires a tag}"
          shift 2
          ;;
        *)
          echo "Unknown build option: $1" >&2
          exit 2
          ;;
      esac
    done
    require_container_cli
    ensure_system_running
    if [ -n "$prebuilt" ]; then
      container build \
        -f "$REPO_ROOT/docker/Dockerfile.prebuilt" \
        --build-arg "BIN_DIR=$prebuilt" \
        --platform "linux/$arch" \
        -c "$build_cpus" -m "$build_mem" \
        -t "$local_tag" "$REPO_ROOT"
    else
      container build \
        -f "$REPO_ROOT/Containerfile" \
        --platform "linux/$arch" \
        -c "$build_cpus" -m "$build_mem" \
        -t "$local_tag" "$REPO_ROOT"
    fi
    ;;
  pull)
    require_container_cli
    ensure_system_running
    container image pull "$IMAGE"
    ;;
  serve)
    run_container 1 serve --bind 0.0.0.0 --port 4190 "$@"
    ;;
  run)
    run_container 0 "$@"
    ;;
  *)
    sed -n '2,16p' "$0"
    ;;
esac
