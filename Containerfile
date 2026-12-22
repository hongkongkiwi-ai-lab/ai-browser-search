# syntax=docker/dockerfile:1.7
# Multi-stage, multi-arch (linux/amd64 & linux/arm64) OCI image for qroute.
# Works with both Docker (`docker build -f Containerfile .`) and Apple Containers
# (`container build -f Containerfile .`).

FROM rust:1-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY ui ./ui
RUN cargo build --release --locked --bin qroute

FROM debian:bookworm-slim AS runtime
ARG DEBIAN_FRONTEND=noninteractive
LABEL org.opencontainers.image.source="https://github.com/hongkongkiwi-ai-lab/ai-browser-search" \
      org.opencontainers.image.description="Zero-hosting single-binary local smart search router with deterministic rules, local semantic matching, privacy firewall, and ultra-fast LLM fallback" \
      org.opencontainers.image.licenses="MIT"

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -m -d /data -s /usr/sbin/nologin qroute \
    && mkdir -p /data/.config/qroute /data/.local/share/qroute \
    && chown -R qroute:qroute /data

COPY --from=builder /src/target/release/qroute /usr/local/bin/qroute
COPY LICENSE /usr/share/doc/qroute/LICENSE

USER qroute
WORKDIR /data
ENV HOME=/data \
    XDG_CONFIG_HOME=/data/.config \
    XDG_DATA_HOME=/data/.local/share

EXPOSE 4190
ENTRYPOINT ["/usr/local/bin/qroute"]
CMD ["--help"]
