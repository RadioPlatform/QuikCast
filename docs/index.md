---
layout: home

hero:
  text: A high-performance audio streaming server.
  tagline: Built in Rust for internet radio and live broadcasts. One binary, one config file, every major audio format.
  actions:
    - theme: brand
      text: Get started in 5 minutes
      link: /guide/quickstart
    - theme: alt
      text: What is Quikcast?
      link: /guide/introduction
    - theme: alt
      text: Configuration reference
      link: /reference/configuration

facts:
  - label: Formats
    value: MP3, AAC, Opus, Vorbis, FLAC
  - label: Delivery
    value: Icecast-style streams, HLS
  - label: Config
    value: One TOML file, reloads on SIGHUP

features:
  - icon: 🎙️
    title: Works with your encoder
    details: BUTT, Liquidsoap, FFmpeg and anything that speaks Icecast. MP3, AAC, Opus, Vorbis and FLAC.
    link: /guide/connect-encoder
    linkText: Connect an encoder
  - icon: 📻
    title: Many streams, one server
    details: Run as many streams as you like, add backups that take over when a source drops, or rebroadcast another station (Icecast and SHOUTcast; HLS is experimental).
    link: /guide/mounts
    linkText: Streams and mounts
  - icon: 🌐
    title: HLS for browsers and apps
    details: Serve HLS audio to phones and web players alongside your classic stream.
    link: /guide/hls
    linkText: Set up HLS
  - icon: 🔒
    title: Secure by default
    details: Native HTTPS, IP and country rules, expiring links, and an admin API that never leaves localhost.
    link: /guide/access-control
    linkText: Control access
  - icon: 🖥️
    title: Built-in console
    details: A web console for live status and listener management ships inside the binary. Nothing else to install.
    link: /guide/operator-console
    linkText: Open the console
  - icon: 📈
    title: Easy to run
    details: Health checks, Prometheus metrics, zero-downtime config reloads and a Docker image.
    link: /guide/production
    linkText: Production checklist
---

## The whole thing in 60 seconds

Create a password, a config file, and start the server:

```sh
mkdir quikcast && cd quikcast && mkdir secrets
openssl rand -hex 16 > secrets/radio-source
```

```toml [quikcast.toml]
[[mounts]]
path = "/radio.mp3"
secret_file = "secrets/radio-source"
```

```sh
quikcast --config quikcast.toml
```

Point your encoder at `http://127.0.0.1:8000/radio.mp3` with the username `source` and your password, then open the same address in any player. That's a working radio station.

[Follow the full quickstart →](/guide/quickstart)
