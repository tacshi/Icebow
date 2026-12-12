# Multi-stage container image for alton-relay.
#
# Build from the repository root:
#   docker build -f packaging/relay/Dockerfile -t alton-relay .
#
# Run with automatic Let's Encrypt TLS + UDP 7842 QAD:
#   docker run -d --name alton-relay --restart unless-stopped \
#     --network host -v alton-relay:/data \
#     ghcr.io/tacshi/alton-relay relay.example.com you@example.com
#
# Run behind an existing TLS reverse proxy:
#   docker run -d --name alton-relay --restart unless-stopped \
#     -p 127.0.0.1:8080:8080 -v alton-relay:/data \
#     ghcr.io/tacshi/alton-relay --plain 0.0.0.0:8080
#
# Print the configured relay URL (with token) at any time:
#   docker exec alton-relay alton-relay --print-address relay.example.com

FROM rust:1-slim-bookworm AS builder

WORKDIR /build

COPY crates/alton-relay/Cargo.toml ./Cargo.toml
COPY crates/alton-relay/src ./src

RUN cargo build --release --bin alton-relay \
    && strip target/release/alton-relay

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /data \
    && chmod 700 /data

COPY --from=builder /build/target/release/alton-relay /usr/local/bin/alton-relay

ENV ALTON_RELAY_HOME=/data
VOLUME ["/data"]

EXPOSE 80/tcp 443/tcp 7842/udp

ENTRYPOINT ["/usr/local/bin/alton-relay"]
