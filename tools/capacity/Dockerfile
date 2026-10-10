FROM rust:1.99.0-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
COPY ui ./ui
RUN cargo build --release --locked && rustc --version > /toolchain.txt \
    && sha256sum target/release/quikcast > /binary.sha256
COPY tools/capacity/listener ./listener
RUN cargo build --release --locked --manifest-path listener/Cargo.toml
FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587
RUN apt-get update && apt-get install -y --no-install-recommends python3 ffmpeg curl \
    && dpkg-query -W > /packages.txt && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/target/release/quikcast /usr/local/bin/quikcast
COPY --from=build /build/listener/target/release/capacity-listener /usr/local/bin/capacity-listener
COPY --from=build /toolchain.txt /binary.sha256 /
COPY fixtures /fixtures
COPY tools/capacity /capacity
ENTRYPOINT ["quikcast"]
