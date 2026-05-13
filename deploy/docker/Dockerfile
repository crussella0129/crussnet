# Multi-stage build for the CrussNet controller.
# Resulting image is intended to run alongside (NOT instead of) a host
# Tailscale daemon — CrussNet talks to the daemon's LocalAPI on the host.
# Network mode `host` or a shared netns is therefore expected at deploy time.

FROM rust:1.83-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --bin crussnet-controller

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/crussnet-controller /usr/local/bin/crussnet-controller
RUN useradd --system --home-dir /var/lib/crussnet --shell /usr/sbin/nologin crussnet \
 && mkdir -p /etc/crussnet /var/lib/crussnet \
 && chown -R crussnet:crussnet /etc/crussnet /var/lib/crussnet
USER crussnet
ENV CRUSSNET_CONFIG=/etc/crussnet/config.toml
EXPOSE 8443
ENTRYPOINT ["/usr/local/bin/crussnet-controller"]
