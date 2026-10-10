# Docker-host capacity validation

This lab measures the current release implementation without performance tuning.
Docker Desktop results describe its Linux VM and shared development host. They
are **not production bare-metal capacity** and do not measure external NIC capacity.

Run from the repository root with Docker Compose, Python 3.9+ and Docker access:

```sh
docker build -f tools/capacity/Dockerfile -t quikcast-capacity:current .
python3 -B tools/capacity/run.py --output evidence/capacity/baseline-01 \
  --steps 100,250,500,1000,2000,3000,4000
python3 -B tools/capacity/analyze.py evidence/capacity/baseline-01
```

Each output directory must be new. The runner creates a uniquely named Compose
project, records container IDs, and removes only that project. It never restarts
Docker, edits kernel settings, changes Tokio settings, or modifies core runtime
code. SIGINT/SIGTERM retain an invalid/interrupted capture and perform cleanup.
Inspect `ownership.json` and `inventory.json` if cleanup fails. Do not blindly
remove other containers or restart Desktop to resolve a benchmark failure.

The normal release profile is `cargo build --release --locked`. Both the server
and external Rust reader use release binaries; image identity, binary hashes,
toolchain, source/config/fixture/harness hashes, git revision and dirty state are
retained. The harness revision is the same repository revision plus the explicit
content hashes when changes have not yet been committed.

The containers have no CPU quota, cpuset, memory limit, swap limit, PIDs limit or
modified descriptor limit. `container-inspect.json`, `vm-inventory.txt` and raw
cgroup samples establish the effective settings, OOM policy and kernel limits.
A 2 GiB *application admission reservation budget* is explicit in the benchmark
configuration to cover the declared 50-source/10,000-listener matrix. It is not
a container memory allocation or an asserted operating capacity. Rings, join
sizes, timeouts, HLS retention/budgets and architecture limits otherwise retain
the normal documented settings. Per-run TOML is frozen in evidence; compare it
before comparing runs with different mount/HLS/auth settings.

Roles use separate PID/cgroup containers sharing one isolated network namespace.
Media traffic uses Linux VM loopback without published-port proxy/bridge NAT overhead. The small generator control endpoint alone is published to a randomly assigned localhost port, protected by a disposable control credential; it bypasses Docker Desktop shared-file replacement races. Each control update is retained with its actual timestamp, so effective ramp rate can be checked.
This is practical on Docker Desktop without changing Desktop host networking
settings. Native Linux can test a separately documented host-network variant;
this lab must not be used to infer native host or physical NIC throughput.

The source replays real MP3 frames at 128 kbps and AAC frames at the recorded
nominal rate; Ogg and FLAC use paced FFmpeg fixture replay with growing media
timelines. FLAC is reencoded to produce a continuous native stream. Encoder CPU
is included in source-container measurements. The Rust clients issue HTTP/1.0,
read continuously, count bytes, admission errors, EOF/read timeouts, connection
durations and bounded admission latency samples. MP3 runs additionally verify
fixture bytes across late joins. Failed clients are not silently retried.

Two-second independent samplers collect process CPU/RSS/swap/threads/FDs/sockets,
cgroup CPU/memory/OOM/I/O/PIDs, VM per-core CPU, memory, load, context switches,
network, socket and system FD data. Docker stats and native host CPU/swap/network
samples are retained separately. Monitoring processes count toward cgroup usage;
Quikcast process CPU excludes them. Loopback traffic may not appear in Docker
stats NET I/O; `/proc/net/dev` and application/client byte rates are primary.

The private operational sampler exercises existing stats, source/mount/listener,
relay, HLS, metrics and health endpoints. Listener listings are bounded to ten
records; active gauges and mount inspections reconcile aggregate counts. HLS
inspection returns the expected 404 when HLS is disabled. UI is disabled except
for explicitly selected mixed cases. A normal UI polling capture belongs to the
mixed case, not hundreds of simulated console sessions.

Every capacity run uses source/light-client warmup (30 s), a recorded listener
ramp (50 connections/s), five seconds for admission settling, steady holds
(60 s default), rate-limited ramp-down, recovery with sources held, and recovery
after stopping sources. A fresh server is created per run; ramp steps share its
process lifetime. Shorter timings are allowed for harness smoke tests only.
Repeat major cases at least twice; use 180 s holds or longer when RSS is still
moving. Never call the highest connected count a safe capacity by itself.

Initial warning indicators are defined before measurement in inventory: 85% CPU
of available VM CPUs, generator lag over one second, unexpected disconnects,
source errors, process swapping, sampling gaps over five seconds, FD usage above
85% of the actual soft limit, management errors or p95 latency over 500 ms, and
RSS growth without a plateau. The analyzer records whole-hold median growth
and compares the peaks and floors of successive halves of the final two minutes
(or the available shorter hold). More than one MiB upward movement in either
envelope rejects the plateau heuristic; bounded object-retirement oscillation
is allowed. The final-minute range is also retained. This is not proof of a
long-term memory plateau. Capacity holds extend in 60-second increments,
up to ten minutes, when those envelopes are still moving upward, source rings have not remained near their configured
byte/entry bounds for that final minute, or samples are insufficient. Actual
phase times and extension reasons are retained; inspect the full time series. Generator exhaustion invalidates a
Quikcast capacity interpretation. Native host swap-out deltas are reported for
the whole capture and each steady interval. Any recorded native swap-out activity
conservatively flags the capture as confounded, even if the guest process has
zero swap. Host/VM saturation is a shared-lab ceiling.

## Scenario matrix

Use fixed total listeners for the initial comparisons, adapted below the measured
baseline knee. Commands below are reproducible scenario definitions, not claims
that every case has been completed. Consult retained run inventories/results.

```sh
# Equivalent total fanout: --mounts 1,5,10,25 with --steps 1000
# Source density: --mounts 1,5,10,25,50 with --steps 0
# Codec matrix: --codec mp3,aac,vorbis,opus,flac,ogg-flac (one per run)
# Initialization churn and admission storm:
python3 -B tools/capacity/run.py --output evidence/capacity/churn \
  --codec opus --steps 250 --churn --storm
# Add --churn-paced for a refill at the recorded normal ramp rate; default
# churn refills are instantaneous bursts and may hit the admission gate.
# Admission auth and ACL: use --signed or --acl at the same baseline target
# Existing relay maximum, stable fanout and origin failover:
python3 -B tools/capacity/run.py --output evidence/capacity/relays \
  --mounts 16 --relays 16 --steps 500 --failover
# Add --relay-readmission-paced to refill at the normal ramp rate after
# origin recovery; the default readmission tests an instantaneous burst.
# Independent live HLS modes: ts-aac,packed-aac,packed-mp3,fmp4-aac,fmp4-flac
python3 -B tools/capacity/run.py --output evidence/capacity/hls \
  --mounts 0 --steps 0 --hls fmp4-aac --hls-clients 100
# Smaller signed HLS case: add --signed
# Mixed direct/relay/HLS/auth/operator workload:
python3 -B tools/capacity/run.py --output evidence/capacity/mixed \
  --mounts 10 --relays 2 --steps 1000 --hls fmp4-aac \
  --hls-streams 4 --hls-clients 100 --signed --ui
```

HLS clients revalidate advancing playlists, follow emitted signed child queries,
fetch each new referenced object once, poll at one-second intervals relative to
two-second publication, and periodically check Range/conditional behavior
(206/304/416). Media payloads are deterministic repeated fixtures with advancing
object sequence numbers and publication revisions. This measures live storage
and HTTP/HLS lifecycle concurrency; it does not establish long-playback decoder
timestamp continuity. Publisher/client errors and generator scheduling lag are
retained. The default ramp keeps client cohorts on their one-second poll cadence.
`--hls-phased` records a separate workload with deterministic offsets across that
second; compare admission behavior without changing server limits or retrying
failed clients. Stored/allocated/ingest/request/status/byte gauges come from existing
Quikcast observability. Deleting producer streams supplies recovery evidence.

The reader control channel is private HTTP, separate from media consumption. Early file-controlled smoke/upper-ramp failures remain invalid evidence; compare exact generator hashes when comparing old and corrected runs.

The initial Rust reader does not negotiate ICY metadata; ordinary continuous
reader capacity is the measured path. ICY overhead requires a separately
identified metadata-aware run. Stopped readers require a bounded dedicated
case held long enough to fill unchanged rings/socket buffers, with healthy
clients continuing alongside them; do not replace normal readers with stopped
sockets or lower buffer settings to manufacture a ceiling.

`manifest.json` hashes frozen raw evidence. Offline `summary.json` is derived
and excluded from that original manifest. Preserve invalid smoke/failed runs.
Results must distinguish highest healthy observed load, warning/failed steps,
first limiter, repeated safe operating region, memory plateau, lifecycle
recovery and the unexecuted portions of the matrix. No automatic production
sizing recommendation is made from one run.

A bounded stopped-reader case is available with `--slow 8 --slow-seconds 480`.
It retains normal continuous clients while eight small-receive-buffer sockets
stop reading. Rings and write deadlines are unchanged. The post-hold peer EOF
checks enlarge the receive window only after the non-reading hold to drain
buffered data and expose a queued FIN. Initial and post-hold socket buffers are
recorded. These checks and existing per-reason disconnect counters must agree; surviving peers
mean eviction has not been established and require a longer diagnostic, not a
performance change. Slow-peer admission currently uses unsigned `/m0`; it is
rejected as an option for signed or zero-mount runs.

Ogg/native-FLAC `--churn` runs also invoke three real FFmpeg late-join decoders
between churn cycles. The decoder probe is an identified additional phase,
not included in fixed-listener steady measurements. Its nonzero exit invalidates
that run; retained decoder logs document errors.

Run the matrix serially with `suite.py --output evidence/capacity/NEW_SUITE`.
Use `--only baseline-upper,baseline-repeat-02,baseline-repeat-03` for the initial
ceiling/repetition group, or select the named cases in `suite.py`. The suite
stops on harness/runtime failure so broken generators are repaired before more
measurements. The runner stops a normal ramp after a sustained 85% VM CPU
warning or a generator scheduling warning, then retains ramp-down/recovery.
A warning is evidence to investigate, not a Quikcast-only capacity claim.
Source-density and multi-mount definitions use a longer 270-second warmup to
fill the unchanged rings before comparing memory. Every command and effective
control timestamp is retained. HLS connections ramp at 25 simulated clients/s;
settling time accounts for that ramp before its steady hold.

HLS deletion retains advertised objects for the existing grace interval.
Short harness smoke recovery may legitimately show pending retention. Full
capacity cases use 30-second post-deletion recovery and require stream/object/
stored-byte gauges to return to zero; base HLS allocation may remain enabled.
`baseline-operations.json` in newer runs supplies the pre-generator descriptor,
RSS and HLS baseline. Allocator-held RSS need not return to startup RSS: check
its stability alongside released logical allocations, counters and descriptors.

Run `python3 -B tools/capacity/test_analyze.py` to check the interpretation guards.

For an offline CPU/RSS time-series figure, after all load has stopped:

```sh
python3 -B tools/capacity/plot.py evidence/capacity/NAME \
  --output evidence/capacity/report/NAME.png
```

This optional reporting command needs Matplotlib. Keep derived figures outside
frozen run directories. Shading identifies measured holds; CPU units distinguish
Quikcast cores from shared VM utilization. Interpret failed captures and host
swap warnings before drawing capacity conclusions from a figure.

On macOS the runner holds a temporary `caffeinate -i -w <runner PID>` assertion
to prevent idle system sleep during a case. It releases the assertion at cleanup;
no persistent power or kernel settings change. A wall-clock hold overrun above
five seconds invalidates the capture. MP3/AAC generators refuse to catch up after
a scheduling gap over one second, because an accelerated backlog is not paced
media. Retain suspend/resume captures as invalid evidence rather than attributing
their timeout/slow-consumer fallout to normal Quikcast capacity.
