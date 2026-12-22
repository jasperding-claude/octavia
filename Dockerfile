# syntax=docker/dockerfile:1.7
FROM rust:1.97-bookworm AS builder
ARG TARGETARCH
WORKDIR /src
COPY . .
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools && \
    rm -rf /var/lib/apt/lists/*
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    set -eux; \
    case "$TARGETARCH" in \
      amd64) target=x86_64-unknown-linux-musl ;; \
      arm64) target=aarch64-unknown-linux-musl ;; \
      *) echo "unsupported Docker architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    rustup target add "$target" wasm32-wasip2; \
    cargo xtask package --target "$target"; \
    mkdir -p /opt/octavia; \
    archive=$(ls /src/target/package/*-"$target".tar.gz | head -n1); \
    tar -xzf "$archive" -C /opt/octavia --strip-components=1; \
    mkdir -p /var/lib/octavia; \
    touch /var/lib/octavia/.keep

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=builder --chown=nonroot:nonroot /opt/octavia /opt/octavia
COPY --from=builder --chown=nonroot:nonroot /var/lib/octavia/.keep /var/lib/octavia/.keep
USER nonroot:nonroot
VOLUME ["/var/lib/octavia"]
EXPOSE 7420
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=6 CMD ["/opt/octavia/bin/octavia", "--data-dir", "/var/lib/octavia", "--url", "https://127.0.0.1:7420/mcp", "--insecure", "status"]
ENTRYPOINT ["/opt/octavia/bin/octavia-engine", "run", "--data-dir", "/var/lib/octavia", "--listen", "0.0.0.0:7420", "--tls-auto"]
