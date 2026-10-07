# Measured milestone 3 results

Docker Desktop lab results, not dedicated-host production sizing. See [the interpretation and review gate](milestone-3.md). Raw samples and exact source/image/harness identity are retained for each scenario. All rates below use the selected post-warmup interval.

## steady-1000-default

[Provenance](../evidence/milestone-3/steady-1000-default/provenance.json) · [Raw samples](../evidence/milestone-3/steady-1000-default/samples.jsonl)

1,000 healthy listeners across 1 mount(s), 128 kbit/s per source, 600 seconds requested / 600.3 seconds through final drain / 300 seconds warmup. Ring cap 4,194,304 bytes and 4,096 entries per source. Only the 1,024 kbit/s cases use accelerated transport pressure with the 128 kbit/s MP3 fixture.

Byte-exact delivery passed for every healthy reader. CPU: **0.281 cores**. Egress: **128.0 Mbit/s**. RSS: **37.49–45.11 MiB**; last-third versus first-third median change **+7.59 MiB**. Payload backing peak **4.00 MiB**.

Sampled metrics latency p50/p95/p99: 2.67/9.11/38.03 ms. Admission p50/p95/p99: 0.51/0.84/1.17 ms. Generator scheduling lag p99/max: 66.54/621.23 ms.

Peak sampled container memory (including sampler/kernel charges): 66.99 MiB; process descriptors: 1,014; threads: 3. Generator maximum RSS: 43.62 MiB. There are 300 post-warmup samples covering 299.0 seconds. After disconnect, source/listener/backing gauges were zero; server exit was zero, without OOM.

[Summary](../evidence/milestone-3/steady-1000-default/summary.json) · [Exact byte totals](../evidence/milestone-3/steady-1000-default/load.json) · [Owner release](../evidence/milestone-3/steady-1000-default/after_disconnect.json)

## rotations-1000

[Provenance](../evidence/milestone-3/rotations-1000/provenance.json) · [Raw samples](../evidence/milestone-3/rotations-1000/samples.jsonl)

1,000 healthy listeners across 1 mount(s), 1024 kbit/s per source, 300 seconds requested / 300.4 seconds through final drain / 60 seconds warmup. Ring cap 4,194,304 bytes and 4,096 entries per source. Only the 1,024 kbit/s cases use accelerated transport pressure with the 128 kbit/s MP3 fixture.

Byte-exact delivery passed for every healthy reader. CPU: **0.334 cores**. Egress: **1023.9 Mbit/s**. RSS: **37.29–37.83 MiB**; last-third versus first-third median change **+0.20 MiB**. Payload backing peak **4.00 MiB**.

Sampled metrics latency p50/p95/p99: 2.80/11.78/15.95 ms. Admission p50/p95/p99: 0.62/1.18/2.65 ms. Generator scheduling lag p99/max: 23.00/277.36 ms.

Peak sampled container memory (including sampler/kernel charges): 58.66 MiB; process descriptors: 1,014; threads: 3. Generator maximum RSS: 70.85 MiB. There are 240 post-warmup samples covering 239.0 seconds. After disconnect, source/listener/backing gauges were zero; server exit was zero, without OOM.

[Summary](../evidence/milestone-3/rotations-1000/summary.json) · [Exact byte totals](../evidence/milestone-3/rotations-1000/load.json) · [Owner release](../evidence/milestone-3/rotations-1000/after_disconnect.json)

## stalled-1000

[Provenance](../evidence/milestone-3/stalled-1000/provenance.json) · [Raw samples](../evidence/milestone-3/stalled-1000/samples.jsonl)

1,000 healthy listeners across 1 mount(s), 1024 kbit/s per source, 180 seconds requested / 180.3 seconds through final drain / 30 seconds warmup. Ring cap 262,144 bytes and 256 entries per source. Only the 1,024 kbit/s cases use accelerated transport pressure with the 128 kbit/s MP3 fixture.

Byte-exact delivery passed for every healthy reader. CPU: **0.262 cores**. Egress: **1023.9 Mbit/s**. RSS: **33.91–33.92 MiB**; last-third versus first-third median change **+0.00 MiB**. Payload backing peak **0.25 MiB**.

Sampled metrics latency p50/p95/p99: 2.37/3.71/10.91 ms. Admission p50/p95/p99: 0.50/1.05/1.88 ms. Generator scheduling lag p99/max: 5.24/118.66 ms.

Peak sampled container memory (including sampler/kernel charges): 96.80 MiB; process descriptors: 1,029; threads: 3. Generator maximum RSS: 71.26 MiB. There are 150 post-warmup samples covering 149.0 seconds. After disconnect, source/listener/backing gauges were zero; server exit was zero, without OOM.

16 readers stopped; 16 slow-consumer/write-stall evictions recorded. Healthy readers retained complete delivery.

[Summary](../evidence/milestone-3/stalled-1000/summary.json) · [Exact byte totals](../evidence/milestone-3/stalled-1000/load.json) · [Owner release](../evidence/milestone-3/stalled-1000/after_disconnect.json)

## churn-1000

[Provenance](../evidence/milestone-3/churn-1000/provenance.json) · [Raw samples](../evidence/milestone-3/churn-1000/samples.jsonl)

1,000 healthy listeners across 1 mount(s), 128 kbit/s per source, 180 seconds requested / 180.2 seconds through final drain / 30 seconds warmup. Ring cap 262,144 bytes and 256 entries per source. Only the 1,024 kbit/s cases use accelerated transport pressure with the 128 kbit/s MP3 fixture.

Byte-exact delivery passed for every healthy reader. CPU: **0.250 cores**. Egress: **128.0 Mbit/s**. RSS: **33.42–40.07 MiB**; last-third versus first-third median change **+1.65 MiB**. Payload backing peak **0.25 MiB**.

Sampled metrics latency p50/p95/p99: 2.38/5.35/23.93 ms. Admission p50/p95/p99: 0.50/0.89/19.97 ms. Generator scheduling lag p99/max: 18.35/320.14 ms.

Peak sampled container memory (including sampler/kernel charges): 64.74 MiB; process descriptors: 1,014; threads: 3. Generator maximum RSS: 36.17 MiB. There are 150 post-warmup samples covering 149.0 seconds. After disconnect, source/listener/backing gauges were zero; server exit was zero, without OOM.

Completed 11,240 FIN/reset listener connections and 1,405 source reconnects, with the separate healthy generation intact.

[Summary](../evidence/milestone-3/churn-1000/summary.json) · [Exact byte totals](../evidence/milestone-3/churn-1000/load.json) · [Owner release](../evidence/milestone-3/churn-1000/after_disconnect.json)

## capacity-10000

[Provenance](../evidence/milestone-3/capacity-10000/provenance.json) · [Raw samples](../evidence/milestone-3/capacity-10000/samples.jsonl)

Retained failure: load generator failed (1); see client.log. This case is not counted as proven capacity.

## capacity-10000-corrected

Unresolved: interrupted or not captured after the Docker execution/cleanup failure. Not counted as benchmark evidence.

## mounts-8

[Provenance](../evidence/milestone-3/mounts-8/provenance.json) · [Raw samples](../evidence/milestone-3/mounts-8/samples.jsonl)

1,000 healthy listeners across 8 mount(s), 128 kbit/s per source, 120 seconds requested / 120.0 seconds through final drain / 30 seconds warmup. Ring cap 262,144 bytes and 256 entries per source. Only the 1,024 kbit/s cases use accelerated transport pressure with the 128 kbit/s MP3 fixture.

Byte-exact delivery passed for every healthy reader. CPU: **0.291 cores**. Egress: **128.0 Mbit/s**. RSS: **35.41–43.05 MiB**; last-third versus first-third median change **+7.62 MiB**. Payload backing peak **2.00 MiB**.

Sampled metrics latency p50/p95/p99: 2.66/5.76/43.75 ms. Admission p50/p95/p99: 0.66/1.27/3.04 ms. Generator scheduling lag p99/max: 220.06/492.25 ms.

Peak sampled container memory (including sampler/kernel charges): 72.08 MiB; process descriptors: 1,021; threads: 3. Generator maximum RSS: 38.38 MiB. There are 90 post-warmup samples covering 89.0 seconds. After disconnect, source/listener/backing gauges were zero; server exit was zero, without OOM.

[Summary](../evidence/milestone-3/mounts-8/summary.json) · [Exact byte totals](../evidence/milestone-3/mounts-8/load.json) · [Owner release](../evidence/milestone-3/mounts-8/after_disconnect.json)

## repeat-1000-1

[Provenance](../evidence/milestone-3/repeat-1000-1/provenance.json) · [Raw samples](../evidence/milestone-3/repeat-1000-1/samples.jsonl)

Retained failure: load generator failed (1); see client.log. This case is not counted as proven capacity.

## repeat-1000-2

Unresolved: interrupted or not captured after the Docker execution/cleanup failure. Not counted as benchmark evidence.

## repeat-1000-3

Unresolved: interrupted or not captured after the Docker execution/cleanup failure. Not counted as benchmark evidence.

## Memory series

![Raw RSS, payload backing and container charges](../evidence/milestone-3/memory.png)

The unexplained late RSS step in the default-ring run is visible and remains a review limitation. No smoothing or subtraction hides allocator/kernel overhead. Other workloads have different rates/rings/generator revisions; compare them as separate scenarios.
