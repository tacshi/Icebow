# Multi-stage container image for icebow-relay.
#
# Build from the repository root:
#   docker build -f packaging/relay/Dockerfile -t icebow-relay .
#
# Run with automatic Let's Encrypt TLS + UDP 7842 QAD:
#   docker run -d --name icebow-relay --restart unless-stopped \
#     --network host -v icebow-relay:/data \
#     ghcr.io/tacshi/icebow-relay relay.example.com you@example.com
#
# Run behind an existing TLS reverse proxy:
#   docker run -d --name icebow-relay --restart unless-stopped \
#     -p 127.0.0.1:8080:8080 -v icebow-relay:/data \
#     ghcr.io/tacshi/icebow-relay --plain 0.0.0.0:8080
#
# Print the configured relay URL (with token) at any time:
#   docker exec icebow-relay icebow-relay --print-address relay.example.com

FROM rust:1-slim-bookworm AS builder

WORKDIR /build

COPY .cargo/config.toml ./.cargo/config.toml
COPY Cargo.toml Cargo.lock ./
COPY crates/icebow-proto/Cargo.toml ./crates/icebow-proto/Cargo.toml
COPY crates/icebow-link/Cargo.toml ./crates/icebow-link/Cargo.toml
COPY crates/icebow-client/Cargo.toml ./crates/icebow-client/Cargo.toml
COPY crates/icebow-ground/Cargo.toml ./crates/icebow-ground/Cargo.toml
COPY crates/icebow-haptics/Cargo.toml ./crates/icebow-haptics/Cargo.toml
COPY crates/icebow-tv-remote/Cargo.toml ./crates/icebow-tv-remote/Cargo.toml
COPY crates/icebowd/Cargo.toml ./crates/icebowd/Cargo.toml
COPY crates/icebow-relay/Cargo.toml ./crates/icebow-relay/Cargo.toml
COPY crates/icebow-android/Cargo.toml ./crates/icebow-android/Cargo.toml
COPY patches/ghostty-vt/Cargo.toml ./patches/ghostty-vt/Cargo.toml
COPY patches/ghostty-vt-sys/Cargo.toml ./patches/ghostty-vt-sys/Cargo.toml
COPY patches/nsh-base/Cargo.toml ./patches/nsh-base/Cargo.toml
COPY patches/nsh-engine/Cargo.toml ./patches/nsh-engine/Cargo.toml
COPY patches/nsh-platform-apple/Cargo.toml ./patches/nsh-platform-apple/Cargo.toml
COPY patches/nsh-platform-ios/Cargo.toml ./patches/nsh-platform-ios/Cargo.toml
COPY patches/nsh-platform-macos/Cargo.toml ./patches/nsh-platform-macos/Cargo.toml
COPY patches/nsh-system-controls/Cargo.toml ./patches/nsh-system-controls/Cargo.toml
COPY patches/sherpa-onnx-sys/Cargo.toml ./patches/sherpa-onnx-sys/Cargo.toml

RUN mkdir -p src \
        crates/icebow-proto/src \
        crates/icebow-link/src \
        crates/icebow-client/src \
        crates/icebow-ground/src \
        crates/icebow-haptics/src \
        crates/icebow-tv-remote/src \
        crates/icebowd/src \
        crates/icebow-android/src \
        patches/ghostty-vt/src \
        patches/ghostty-vt-sys/src \
        patches/nsh-base/src \
        patches/nsh-engine/src \
        patches/nsh-platform-apple/src \
        patches/nsh-platform-ios/src \
        patches/nsh-platform-macos/src \
        patches/nsh-system-controls/src \
        patches/sherpa-onnx-sys/src \
    && touch src/main.rs \
        crates/icebow-proto/src/lib.rs \
        crates/icebow-link/src/lib.rs \
        crates/icebow-client/src/lib.rs \
        crates/icebow-ground/src/lib.rs \
        crates/icebow-haptics/src/lib.rs \
        crates/icebow-tv-remote/src/lib.rs \
        crates/icebowd/src/lib.rs \
        crates/icebowd/src/main.rs \
        crates/icebow-android/src/lib.rs \
        patches/ghostty-vt/src/lib.rs \
        patches/ghostty-vt-sys/build.rs \
        patches/ghostty-vt-sys/src/lib.rs \
        patches/nsh-base/src/lib.rs \
        patches/nsh-engine/src/lib.rs \
        patches/nsh-platform-apple/src/lib.rs \
        patches/nsh-platform-ios/src/lib.rs \
        patches/nsh-platform-macos/src/lib.rs \
        patches/nsh-system-controls/src/lib.rs \
        patches/sherpa-onnx-sys/build.rs \
        patches/sherpa-onnx-sys/src/lib.rs

COPY crates/icebow-relay/src ./crates/icebow-relay/src

RUN cargo build --release --locked -p icebow-relay --bin icebow-relay \
    && strip target/release/icebow-relay

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libcap2-bin \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --no-create-home --shell /usr/sbin/nologin icebow-relay \
    && mkdir -p /data \
    && chown icebow-relay:icebow-relay /data \
    && chmod 700 /data

COPY --from=builder /build/target/release/icebow-relay /usr/local/bin/icebow-relay

RUN setcap 'cap_net_bind_service=+ep' /usr/local/bin/icebow-relay

ENV ICEBOW_RELAY_HOME=/data
VOLUME ["/data"]

USER icebow-relay:icebow-relay

EXPOSE 80/tcp 443/tcp 7842/udp

ENTRYPOINT ["/usr/local/bin/icebow-relay"]
