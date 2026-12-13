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

COPY .cargo/config.toml ./.cargo/config.toml
COPY Cargo.toml Cargo.lock ./
COPY crates/alton-proto/Cargo.toml ./crates/alton-proto/Cargo.toml
COPY crates/alton-link/Cargo.toml ./crates/alton-link/Cargo.toml
COPY crates/alton-client/Cargo.toml ./crates/alton-client/Cargo.toml
COPY crates/altond/Cargo.toml ./crates/altond/Cargo.toml
COPY crates/alton-relay/Cargo.toml ./crates/alton-relay/Cargo.toml
COPY patches/ghostty-vt/Cargo.toml ./patches/ghostty-vt/Cargo.toml
COPY patches/ghostty-vt-sys/Cargo.toml ./patches/ghostty-vt-sys/Cargo.toml
COPY patches/nsh-base/Cargo.toml ./patches/nsh-base/Cargo.toml
COPY patches/nsh-platform-apple/Cargo.toml ./patches/nsh-platform-apple/Cargo.toml
COPY patches/nsh-platform-ios/Cargo.toml ./patches/nsh-platform-ios/Cargo.toml
COPY patches/nsh-system-controls/Cargo.toml ./patches/nsh-system-controls/Cargo.toml

RUN mkdir -p src \
        crates/alton-proto/src \
        crates/alton-link/src \
        crates/alton-client/src \
        crates/altond/src \
        patches/ghostty-vt/src \
        patches/ghostty-vt-sys/src \
        patches/nsh-base/src \
        patches/nsh-platform-apple/src \
        patches/nsh-platform-ios/src \
        patches/nsh-system-controls/src \
    && touch src/main.rs \
        crates/alton-proto/src/lib.rs \
        crates/alton-link/src/lib.rs \
        crates/alton-client/src/lib.rs \
        crates/altond/src/lib.rs \
        crates/altond/src/main.rs \
        patches/ghostty-vt/src/lib.rs \
        patches/ghostty-vt-sys/src/lib.rs \
        patches/nsh-base/src/lib.rs \
        patches/nsh-platform-apple/src/lib.rs \
        patches/nsh-platform-ios/src/lib.rs \
        patches/nsh-system-controls/src/lib.rs

COPY crates/alton-relay/src ./crates/alton-relay/src

RUN cargo build --release --locked -p alton-relay --bin alton-relay \
    && strip target/release/alton-relay

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libcap2-bin \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --no-create-home --shell /usr/sbin/nologin alton-relay \
    && mkdir -p /data \
    && chown alton-relay:alton-relay /data \
    && chmod 700 /data

COPY --from=builder /build/target/release/alton-relay /usr/local/bin/alton-relay

RUN setcap 'cap_net_bind_service=+ep' /usr/local/bin/alton-relay

ENV ALTON_RELAY_HOME=/data
VOLUME ["/data"]

USER alton-relay:alton-relay

EXPOSE 80/tcp 443/tcp 7842/udp

ENTRYPOINT ["/usr/local/bin/alton-relay"]
