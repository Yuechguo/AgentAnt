# syntax=docker/dockerfile:1

# Peer authentication resolves kernel UIDs in the database container's passwd
# file. A worker connecting to the socket cannot claim to be the proxy or DBA.
FROM postgres:16-alpine@sha256:e7642ac3e515e24afb33f63eb6a21f3326e4c0ae6110129f5ef206ee48502c93 AS database
RUN test "$(id -u postgres):$(id -g postgres)" = 70:70 \
    && adduser -S -D -H -G postgres -u 10001 ant_proxy \
    && adduser -S -D -H -G postgres -u 10002 ant_worker
COPY --chmod=0555 deploy/compose/agentant-local /usr/local/bin/

FROM node:24.24.0-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS console
WORKDIR /src/apps/console
COPY apps/console/package.json apps/console/pnpm-lock.yaml ./
RUN npm install --global --ignore-scripts pnpm@10.34.10 \
    && pnpm install --frozen-lockfile
COPY apps/console/ ./
RUN pnpm run build

# The base provides rustup. rust-toolchain.toml selects the actual compiler.
FROM rust:slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*
COPY rust-toolchain.toml ./
RUN rustup show active-toolchain
COPY Cargo.toml Cargo.lock ./
COPY adapters/ adapters/
COPY crates/ crates/
COPY apps/ant/ apps/ant/
COPY apps/collector/ apps/collector/
COPY apps/proxy/ apps/proxy/
COPY apps/worker/ apps/worker/
COPY db/ db/
COPY skills/ skills/
COPY deploy/compose/local.sql deploy/compose/
ARG CARGO_BUILD_JOBS=3
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo build --release --locked --workspace \
        --bin ant-proxy --bin ant-worker --bin ant-migrate --bin agentant
COPY --from=console /src/apps/console/dist/ apps/console/dist/
COPY ops/package_client.py ops/
RUN python3 -B ops/package_client.py

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /srv/agentant
COPY --from=build /src/target/release/ant-proxy /src/target/release/ant-worker /src/target/release/ant-migrate /usr/local/bin/
COPY --from=build /src/apps/console/dist/ apps/console/dist/
RUN chmod 0555 apps/console/dist/install/agentant \
    && ln -s /srv/agentant/apps/console/dist/install/agentant /usr/local/bin/agentant
USER 10001:70
CMD ["ant-proxy"]
