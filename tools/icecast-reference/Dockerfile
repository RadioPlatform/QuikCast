FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587
ARG ICECAST_RELEASE
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential pkg-config libxml2-dev libxslt1-dev libogg-dev \
    libvorbis-dev libtheora-dev libspeex-dev libcurl4-openssl-dev libssl-dev librhash-dev \
    && rm -rf /var/lib/apt/lists/*
COPY vendor/ /sources/
COPY SHA256SUMS /sources/SHA256SUMS
RUN cd /sources && sha256sum -c SHA256SUMS \
    && tar xzf libigloo-0.9.5.tar.gz \
    && cd libigloo-0.9.5 && ./configure && make -j2 && make install && ldconfig
RUN cd /sources && tar xzf icecast-${ICECAST_RELEASE}.tar.gz \
    && cd icecast-${ICECAST_RELEASE} \
    && ./configure --prefix=/opt/icecast && make -j2 && make install \
    && /opt/icecast/bin/icecast -v > /sources/binary-version.txt 2>&1 \
    && dpkg-query -W > /sources/packages.txt
COPY icecast.xml /reference/icecast.xml
USER nobody
ENTRYPOINT ["/opt/icecast/bin/icecast", "-c", "/reference/icecast.xml"]
