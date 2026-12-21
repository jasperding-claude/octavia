# syntax=docker/dockerfile:1.7
FROM rust:1.86-bookworm AS builder
WORKDIR /src
COPY . .
RUN rustup target add x86_64-unknown-linux-musl && \
    apt-get update && apt-get install -y --no-install-recommends musl-tools && rm -rf /var/lib/apt/lists/*
RUN cargo build --release --target x86_64-unknown-linux-musl -p octavia-engine -p octavia-cli

FROM debian:bookworm-slim
RUN groupadd --system octavia && useradd --system --gid octavia --home-dir /var/lib/octavia octavia && \
    mkdir -p /var/lib/octavia /opt/octavia/plugins && chown -R octavia:octavia /var/lib/octavia /opt/octavia
COPY --from=builder /src/target/x86_64-unknown-linux-musl/release/octavia-engine /usr/local/bin/octavia-engine
COPY --from=builder /src/target/x86_64-unknown-linux-musl/release/octavia /usr/local/bin/octavia
USER octavia
VOLUME ["/var/lib/octavia"]
EXPOSE 7420
HEALTHCHECK --interval=10s --timeout=5s --start-period=20s CMD ["/usr/local/bin/octavia", "status", "--insecure"]
ENTRYPOINT ["/usr/local/bin/octavia-engine", "run", "--data-dir", "/var/lib/octavia", "--listen", "0.0.0.0:7420", "--tls-auto"]
