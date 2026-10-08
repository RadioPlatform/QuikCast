# Quikcast documentation

Quikcast serves externally encoded continuous audio, pulls configured continuous relays, and independently serves externally produced MPEG-TS, packed AAC/MP3 and fMP4 AAC/FLAC HLS assets. Start with the configuration guide, then use the operator and engineering references for your workflow.

## Operator guides

- [Configuration guide](configuration.md): startup, credentials, mounts, resource limits, relays, HLS, and proxy deployment.
- [Continuous relays](continuous-relays.md): upstream connections, retry behavior, and relay operations.
- [Management API](management-api.md): authenticated inspection and control.
- [Manual validation](manual-validation.md): the encoder, player, proxy, and lifecycle checklist.

## Current scope

The [feature freeze](feature-freeze.md) records the accepted standalone scope. The [feature roadmap](feature-roadmap.md) tracks validation gates and deferred work. Configuration details are checked against the implementation as of 2026-10-08.

## Engineering and historical evidence

Read the [architecture](architecture.md), [engineering contracts](engineering.md), and [protocol decisions](protocol.md) for implementation details. Milestone and review topics retain their original review dates and conclusions; use the current configuration guide and feature freeze for the current operator contract.

Evidence downloads are snapshots of the repository files referenced by each topic. Paths written as inline code in historical reports describe their original repository layout.

- [HLS audio containers](hls-audio-containers.md): typed object ingest, initialization dependencies, container validation and retention.
