---
layout: home

hero:
  text: A high-performance audio streaming server.
  tagline: For internet radio and live broadcasts. One binary, one config file, every major audio format.
  actions:
    - theme: brand
      text: Get started
      link: /guide/quickstart
    - theme: alt
      text: What is Quikcast?
      link: /guide/introduction

features:
  - title: Works with your encoder
    details: BUTT, Liquidsoap, FFmpeg and anything that speaks Icecast.
    link: /guide/connect-encoder
  - title: Many streams, one server
    details: Backups that take over when a source drops, and relays of other stations.
    link: /guide/mounts
  - title: HLS for browsers and apps
    details: Serve HLS to phones and web players alongside your classic stream.
    link: /guide/hls
  - title: Secure by default
    details: HTTPS, IP and country rules, expiring links, and an admin API that stays on localhost.
    link: /guide/access-control
  - title: Built-in console
    details: Live status and listener management, inside the binary.
    link: /guide/operator-console
  - title: Easy to run
    details: Health checks, Prometheus metrics, config reloads and a Docker image.
    link: /guide/production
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
