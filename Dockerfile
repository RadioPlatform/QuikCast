# Quikcast — Dokploy / Docker image.
#
# Build:   docker build -t quikcast .
# Run:     docker run --rm -p 8000:8000 \
#            -v ./config/quikcast.docker.toml:/etc/quikcast/quikcast.toml:ro \
#            -v ./secrets:/etc/quikcast/secrets:ro \
#            quikcast
# Compose: docker compose up --build
#
# Notes:
# - `listen` MUST be 0.0.0.0:8000 inside the container (see config/quikcast.docker.toml).
# - `admin_listen` MUST stay loopback (127.0.0.1:9090); startup validation rejects
#   a non-loopback admin binding. Do not publish 9090. The HEALTHCHECK below hits
#   it from inside the container, where /health/live, /health/ready and /metrics live.
# - The operator UI and country database are embedded in the binary; no Node.js
#   or extra runtime is needed (ui/style.css is checked in, see ui/build.mjs).
# - The container runs as the non-root `quikcast` user, so mounted secret files
#   must be readable by it (e.g. chmod 644, or chown to the container uid).
# - Open files: each listener is one descriptor. Run with a nofile limit above
#   limits.max_connections, e.g. `docker run --ulimit nofile=65536:65536 ...` or `ulimits.nofile`
#   in Compose/Dokploy. Quikcast raises its soft limit to the hard limit at startup, logs the
#   result ("open-file limit"), and shrinks public admission to fit if the hard limit is too low.
# - Secrets resolve relative to the config file (secret_file = "secrets/..."),
#   so keep quikcast.toml and its secrets/ directory siblings.

# ---- build ----
FROM rust:1.99.1-slim-bookworm@sha256:f2c004e3d2d8b547e8cf7ffbc29205385f4e71d23e53e4e383065db5e9f822cd AS build
WORKDIR /build

# Cache dependency compilation: build against stub sources first so this layer
# is reused until Cargo.toml / Cargo.lock change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo '' > src/lib.rs \
    && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked --bin quikcast \
    && rm -rf src target/release/quikcast* target/release/deps/quikcast* target/release/.fingerprint/quikcast*
COPY src ./src
COPY assets ./assets
COPY ui ./ui
RUN cargo build --release --locked --bin quikcast

# ---- runtime ----
FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587

RUN apt-get update \
    && apt-get upgrade -y --no-install-recommends \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --no-create-home --shell /usr/sbin/nologin --user-group quikcast \
    && mkdir -p /etc/quikcast /etc/quikcast/secrets \
    && chown -R quikcast:quikcast /etc/quikcast

COPY --from=build /build/target/release/quikcast /usr/local/bin/quikcast
# Ship a ready-to-mount example; override by mounting your own file at the same path.
COPY config/quikcast.docker.toml /etc/quikcast/quikcast.toml

USER quikcast:quikcast

ENV QUIKCAST_CONFIG=/etc/quikcast/quikcast.toml \
    RUST_LOG=quikcast=info

# Public streaming listener only. admin_listen (127.0.0.1:9090) stays internal
# by design — see config validation in src/config.rs.
EXPOSE 8000

# Admin endpoints are loopback-only, so probe from inside the container.
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:9090/health/live > /dev/null || exit 1

ENTRYPOINT ["quikcast"]
CMD ["--config", "/etc/quikcast/quikcast.toml"]
