FROM rust:1.99.0-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY tests ./tests
COPY fixtures/icecast/2.5.0/tone.mp3 ./fixtures/icecast/2.5.0/tone.mp3
COPY fixtures/icecast/2.4.4-media-complete ./fixtures/icecast/2.4.4-media-complete
COPY fixtures/hls ./fixtures/hls
RUN cargo build --release --locked && cargo test --locked --all \
    && sha256sum Cargo.toml Cargo.lock src/*.rs src/media/*.rs src/hls/*.rs > /build/source-manifest.txt \
    && rustc --version > /build/toolchain.txt && cargo --version >> /build/toolchain.txt
FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587
RUN apt-get update && apt-get install -y --no-install-recommends python3 curl ffmpeg \
    && dpkg-query -W > /packages.txt && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/target/release/quikcast /usr/local/bin/quikcast
COPY --from=build /build/toolchain.txt /toolchain.txt
COPY --from=build /build/source-manifest.txt /source-manifest.txt
COPY tools/proof /proof
COPY fixtures/icecast/2.5.0/tone.mp3 /tone.mp3
USER nobody
ENTRYPOINT ["quikcast"]
