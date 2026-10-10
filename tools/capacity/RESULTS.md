# Docker-host capacity validation

Measured 9–10 October 2026. This is the first capacity pass on the available
development host. Quikcast runtime code and performance settings were not tuned.

## Decision

The largest completed continuous-delivery observation was **8,000 MP3 listeners
at approximately 1.024 Gbps for 90 seconds**. Audio verification and delivery
counters passed, but shared Docker VM CPU averaged **93.3%**, above the predefined
85% warning, and native host swap activity confounded the capture. The ramp
stopped there. **8,000 is not a healthy operating target or a production limit.**

A final **4,000-listener, 180-second hold** delivered 512 Mbps with no recorded
native swap-outs, stable steady-state RSS, correct listener/source counts, and
zero admission, unexpected-disconnect or audio-verification errors. Its paired
repeat also delivered correctly, but recorded substantial host swap-outs.
**Recommended safe operating load: unestablished.** There is only one clean
major-load repeat, finite observation windows, and significant host variance.

The first sustained warning in the latest upper ramp was shared VM CPU. Separate
burst tests reached the configured **128 pending-header admission slots** while
average CPU was low. These findings distinguish sustained media delivery from
instantaneous connection admission. No Quikcast-only hard ceiling, physical NIC
limit, or portable production capacity was established.

## Environment and reproducibility

- Host: Intel Core i7-9750H, 6 physical / 12 logical CPUs, 16 GiB RAM; macOS
  26.7.1 build 25G241, Darwin 25.6.0, x86_64.
- Docker Desktop 4.87.0 (236836), Engine 29.7.2, containerd 2.2.5, runc 1.3.6;
  Linux 7.0.12-linuxkit VM with **4 CPUs / 4,102,156,288 bytes RAM** and cgroup v2.
- Quikcast 0.1.0; repository HEAD
  `b32651362bb81d70310fa4fe8bd28b108303f62f`; Rust 1.99.0;
  normal `cargo build --release --locked` profile.
- Quikcast binary SHA-256:
  `6f5d904702fc8491c2dc54635bae0bbfd35b2a288564d0b48acf7c449ae30cfe`.
- Containers have no CPU, memory, swap, cpuset or PID quotas. Effective nofile
  limit is 1,048,576. Inventories, inspection output, cgroups and socket/kernel
  settings are retained per run. Completed representative cases did not OOM.
- Deterministic application configuration: 4 MiB / 4,096-entry source rings,
  64 KiB joins, 5 s header deadline, 10 s source/write/shutdown deadlines;
  12,000 total connections, 128 handshakes, 10,000 listeners, and an explicit
  2 GiB retained-audio **admission reservation budget**. That budget is neither
  an RSS allocation nor a measured safe capacity. Each run freezes its full TOML,
  including HLS/auth/relay differences.
- Separate source, continuous-reader, HLS and origin processes are measured in
  separate role containers. Media uses their isolated shared Linux network
  namespace and VM loopback. The private control port alone is published to a
  random localhost port. There is no physical NIC throughput result.

The [lab README](/Users/joey/Herd/quikcast/tools/capacity/README.md) gives commands,
thresholds and limitations. Every run freezes its inputs, fixtures, command,
binary/image identity, control timestamps and raw telemetry. Uncommitted harness
changes are identified by content hashes. The aggregate
[results JSON](/Users/joey/Herd/quikcast/evidence/capacity/report/capacity-results.json)
contains all **50 captures**, including failed/interrupted smoke cases; every raw
manifest verified successfully. `summary.json` and figures are derived artifacts.
Suite indexes can contain older derived interpretations; use the final per-run
summaries and aggregate JSON.

## Continuous baseline and variance

The corrected upper ramp in
[matrix/baseline-upper](/Users/joey/Herd/quikcast/evidence/capacity/matrix/baseline-upper/summary.json)
observed:

- 4,000: 90 s; Quikcast 1.368 CPU cores; VM 58.2%; peak RSS 152.5 MiB;
  approximately 512 Mbps verified delivery.
- 6,000: 150 s after an adaptive extension; 1.630 cores; VM 72.4%; peak RSS
  262.8 MiB. Its final memory envelope still moved, so a stable memory operating
  point was not established at this step.
- 8,000: 90 s; 2.085 cores; VM 93.3%; peak RSS 327.2 MiB; approximately
  1,024 Mbps verified delivery. The predefined CPU warning stopped further ramping.

Reader generator CPU was 0.88 / 1.15 / 1.51 cores at these steps. Scheduling lag
remained below 70 ms, with no failed admissions, unexpected EOFs or invalid MP3
bytes. This does not indicate independent generator exhaustion, but the generator
shares the four-core VM and materially contributes to its ceiling. Maximum server
FD count was 8,013, less than 1% of its actual soft limit. FD exhaustion was not
the observed limiter. Server thread count remained five.

Earlier, heavily confounded upper testing crossed the VM warning at 6,000
listeners (91.7%). Its results remain observations, not a conflicting definitive
maximum. Desktop/host interference changes the shared ceiling.

Two final comparable repeats used a 270 s source/light-reader warmup followed by
4,000 listeners for 180 s:

- [Repeat 01](/Users/joey/Herd/quikcast/evidence/capacity/matrix-completion/baseline-stable-01/summary.json):
  1.355 server cores; VM 56.7%; peak steady RSS 155.6 MiB; 512.006 Mbps;
  1,804.6 MiB native swap-outs over the capture, including the hold.
- [Repeat 02](/Users/joey/Herd/quikcast/evidence/capacity/matrix-completion/baseline-stable-02/summary.json):
  1.209 server cores; VM 51.1%; peak steady RSS 155.1 MiB; approximately 512 Mbps;
  no recorded native swap-outs.

Both had zero delivery errors and passed the final steady-state memory envelope.
Server CPU differed by about 12% relative to the lower observation; VM utilization
differed by 5.6 percentage points. Earlier 180 s repeats used about 1.51–1.53
cores and 63.5–65.0% VM CPU, with host swap and one late RSS jump. This variance
prevents treating a single clean repeat as a safe operating recommendation.

![Upper ramp CPU and memory](/Users/joey/Herd/quikcast/evidence/capacity/report/baseline-upper.png)

![Final clean hold and recovery](/Users/joey/Herd/quikcast/evidence/capacity/report/baseline-repeat-clean.png)

## Mount density, source density and codecs

The fixed-fanout comparison used **1,000 total MP3 listeners**, spread across
1 / 5 / 10 / 25 mounts. The warmed one-mount observation is the initial hold of
`matrix-completion/churn-paced`; the other cases are in `matrix-awake`.
Server CPU was 0.334 / 0.357 / 0.315 / 0.332 cores and peak RSS was
64.8 / 77.0 / 104.1 / 169.6 MiB. All delivered correctly, with balanced per-mount
listener counts and one active source per mount. The 5- and 10-mount captures had
native swap activity; no strong throughput ranking is justified. Memory increases
with retained rings and per-source state.

Source-only 1 / 5 / 10 / 25 / 50 mount cases warmed for 270 s and held for about
90 s. Peak RSS was 26.1 / 44.6 / 67.7 / 136.8 / 251.9 MiB; VM busy was
1.2 / 1.8 / 2.4 / 4.4 / 7.6%. Source/ring counts reconciled and released at
cleanup. The 25- and 50-source captures had native swap activity. Fifty sources
stayed within the existing mount architecture; this was not a source ceiling test.

MP3, AAC, Vorbis, Opus, native FLAC and Ogg FLAC each had a representative
250-reader run and repeated churn. MP3 verification compares real cyclic fixture
bytes across joins. Other readers establish admission and continuous byte delivery;
three real FFmpeg late-join decode probes additionally passed for each
Vorbis/Opus/native-FLAC/Ogg-FLAC case. Later probes used strict `-xerror`; the initial
Vorbis probes had successful exits and empty error logs without that flag.

Codec rates differ materially. Measured source audio rates were approximately
98.7 kbps AAC, 25.3 kbps Vorbis, 119.3 kbps Opus, 111.9 kbps native FLAC and
99.9 kbps Ogg FLAC, versus 128 kbps MP3. FLAC tone compression is particularly
unrepresentative of general music. Fixed listener counts are not equal-byte
throughput comparisons or per-codec maxima.

AAC and Vorbis did **not** establish a fully warmed source-ring memory plateau in
their retained holds; Vorbis reached the ten-minute observation cap. Opus and
both FLAC runs passed their final envelope/ring checks. All codec cases had zero
continuous-reader delivery errors. Several had host swap confounds. Each codec's
exact timing, generator CPU, media probe and initialization logs remain in
`matrix-awake/codec-*`; the MP3 comparison is `matrix/baseline-codec-250`.

## HLS and auth

All five supported modes—MPEG-TS AAC, packed AAC, packed MP3, fMP4 AAC and
fMP4 FLAC—completed **100-client** representative cases. Publishers advanced live
playlist sequences every two seconds. Clients revalidated playlists, fetched new
referenced objects, checked exact payloads, and exercised 206 / 304 / 416 behavior.
All modes had zero publisher/client errors, low shared VM CPU (about 3.6–3.7%),
and zero stream/object/stored-byte gauges after deletion plus the retention grace.
Actual holds extended to approximately 240–601 s while RSS warmed or oscillated.
Packed MP3 had host swap activity; the other four mode captures did not record
native swap-outs.

These are live storage/HTTP lifecycle measurements. Object identities and
publication revisions advance, but media payloads repeat fixtures. They do not
establish long-playback decoder timestamp continuity or a full-player QoE result.

The [batched 250-client case](/Users/joey/Herd/quikcast/evidence/capacity/matrix-awake/hls-ramp-250/summary.json)
had **122 admission rejections**, leaving 128 active clients. Requests from
one-second polling cohorts reached the pending-header gate. VM CPU was about 5%
and generator CPU/lag had spare capacity. This is not a 128-HLS-client maximum.

The separate [phased 250-client case](/Users/joey/Herd/quikcast/evidence/capacity/matrix-final/hls-ramp-250-phased/summary.json)
used recorded deterministic poll offsets, no retries, and unchanged server
configuration. It sustained all 250 for 300 s with zero errors, 9.7% VM CPU,
0.117 server cores and peak RSS 70.9 MiB. It was host-swap-confounded. Both workload
definitions and failures are preserved; successful offsets do not erase the
batched admission finding. The example 500 / 1,000 HLS-client steps were not run.

Unsigned and signed HLS each completed a 50-client comparison, including emitted
signed child-object queries and range/revalidation behavior. Signed continuous
streaming completed at 1,000 listeners, as did an enabled IP/User-Agent allow ACL.
Both continuous cases had zero delivery errors and stable final hold envelopes.
Server CPU observations were 0.438 cores signed and 0.472 cores ACL versus
0.334 cores for the warmed unsigned one-mount baseline. Different observation
times and host interference prevent attributing this difference solely to auth.
The ACL and warmed unsigned captures were clean of recorded swap-outs; signed
continuous and both 50-client HLS captures were confounded. This was representative
policy overhead testing, not an adversarial auth-policy audit.

## Churn, slow peers and relays

- The 1,000-reader burst churn/storm case recorded 88 then 197 additional
  rejections in the first two 500-reader refill bursts. The third refill reached
  1,000; the final storm added 153 rejections and settled at 847 readers.
  **438 generator admission failures matched 438 server admission rejections**.
  Existing streams had zero unexpected disconnects or invalid audio, and the
  source stayed healthy. A completed harness run does not mean its storm target
  was admitted successfully.
- The separate paced 1,000-reader case refilled at 50 connections/s through three
  half-down/full-up cycles, reached every target and recorded zero errors or
  admission rejections. Its capture had no recorded native swap-outs. Management
  p95 latency remained below 4 ms in its initial steady hold.
- Eight nonreading peers were held for 480 s alongside 1,000 normal readers.
  All eight were admitted and all eight were evicted: server disconnect reason
  **write_stall = 8**, peer EOF/reset = 8, surviving slow peers = 0. Normal readers
  had zero errors. Server RSS stayed about 65.8 MiB during the pathological hold.
  `slow_consumer = 0` is consistent with eviction by write deadline rather than
  ring-lag classification. Tiny receive windows belonged only to the diagnostic
  peers; server buffers/rings/deadlines were unchanged. Post-hold windows were
  enlarged solely to drain buffered data and expose queued FINs. This capture
  had host swap activity.
- Sixteen configured relays sustained 500 listeners before origin failures.
  Primary and backup availability changes disconnected the downstream source
  epochs, producing the expected 500 listener EOFs; readers do not silently retry.
  All 16 relay workers recovered. The first simultaneous readmission rejected
  48 of 500 new readers at the handshake gate and is retained as failed evidence.
  The separate paced repeat readmitted all 500 with zero new admission failures,
  all 16 relays connected, and no connecting/backoff workers at that checkpoint.
  Origin/relay attempt counters stopped rising once origins were healthy; server
  steady CPU was 0.238 cores, VM 10.3%, peak RSS 115.8 MiB, and that repeat had no
  recorded swap-outs.

Diagnostic phase summaries include server states and reader counters; see
`matrix-final/churn-storm`, `matrix-completion/churn-paced`,
`matrix-final/slow-consumers`, `matrix-final/relays-16`, and
`matrix-completion/relays-16-paced` in the aggregate JSON.

## Mixed workload and recovery

The [mixed case](/Users/joey/Herd/quikcast/evidence/capacity/matrix-completion/mixed/summary.json)
used ten continuous mounts (eight direct sources and two relay sources), 1,000
total continuous listeners, four fMP4 AAC HLS streams with 100 clients, continuous
URL signing, signing on the first HLS stream, UI enabled, and operational polling.
This deliberately scales down the example workload for the shared host.

It held for 361 s after memory extensions, with zero continuous/HLS errors,
0.353 server cores and 17.3% shared VM CPU. Operational endpoint p95 latency was
below 2 ms. Peak RSS reached **298.4 MiB** after substantial growth, then its final
two-minute envelope stopped rising. The observation is finite; it is not a
long-term memory guarantee. Native swap-outs of 596.5 MiB confounded the capture.

![Mixed workload CPU and memory](/Users/joey/Herd/quikcast/evidence/capacity/report/mixed.png)

Completed full cases reconciled active listener/source counts after stopping
generators. Sampled FDs returned to the 12-FD baseline and threads to five;
retained-audio allocation returned to zero. HLS deletion cleared stream, object
and stored-byte gauges after grace, while a small enabled-component allocation
could remain. Configured relay workers entered bounded backoff when origins were
stopped; their configured count and relay reservation are expected to remain
until server shutdown. Completed server exits were graceful with no cleanup
errors. No benchmark containers or temporary idle-sleep assertion remained.

RSS **does not consistently return to startup RSS**, even when logical allocations
and FDs clear. The final 4,000-reader repeat's last 30 s recovery range was
16.4 MiB and RSS rose to about 180.4 MiB; its recovery memory plateau was not
established. Mixed recovery ended around 276 MiB, with a 2.2 MiB range. Other cases
had flat retained RSS. These captures do not demonstrate a leak, nor prove that
allocator-held RSS is permanently bounded. A longer recovery/soak measurement is
needed before memory contributes to a safe-capacity recommendation.

## Invalid evidence and remaining limits

Early file-control failures, an HLS client-retirement harness failure, a partial
JSONL read/helper error, and a host sleep interruption are preserved. The sleeping
multi-mount capture has approximately 24 minutes of simultaneous sampler gaps
and corroborating host power events; its source catch-up burst and downstream
errors are **not normal Quikcast capacity evidence**. Subsequent runs used a
temporary idle-sleep assertion, strict complete-record parsing, private HTTP
control, and a source scheduling-gap guard. These are benchmark correctness
changes, not runtime optimization. Harness hashes distinguish the iterations.

The measured matrix covers the requested representative features. It does not
establish absolute ceilings for every codec/mount/relay/HLS combination, 10,000
continuous listeners, 500/1,000 phased HLS clients, long-duration FLAC music,
ICY metadata-aware clients, external-network capacity, or a production-sized
mixed workload. Major continuous cases were repeated; the mixed case and most
secondary cases have one completed representative capture. A dedicated quiet
host or VM, repeated long holds and longer recovery are the next validation
steps. Performance tuning remains outside this milestone.

## Verification

Normal release image built successfully; standalone Rust reader formatting and
locked offline compilation passed. All Python files parse. Thirteen interpretation
tests cover counter/generator failures, sample interruptions, unfinished records,
host swap, per-mount mismatches, ring warmup and late RSS changes. All 50 evidence
manifests verify; `git diff --check` passes. Scientific figures were rendered and
visually inspected after load stopped. No core runtime source changes were made.
