# Eager User Skill bind contract and measurement

The [User Skill synchronization contract](../skill-discovery.md#global-user-skills-on-a-client) defines the absolute 120-second readiness budget, attachment layouts, and sharing proof requirements.

The read-only WSS regression uses TLS loopback and removes owner write permission
from both the product root and collection to deny root-challenge and cache-lock
creation. It checks the failure diagnostic for that boundary. The local
read-only Unix regression covers local admission. The controlled-delay cold WSS
cases below cover readiness across distinct filesystems.

## Reproducible timing fixture

`measure_real_client_eager_cold_and_hit_readiness` launches the real staged
Execution Client with a fresh, separate HOME for each of three pairs. It creates
one package containing a 1 MiB regular `SKILL.md` and eight 1 MiB regular
attachments before timing. The first eager discovery is a cold Client cache;
the immediately repeated discovery uses the same unchanged marker and cache.
The fixture asserts 9 MiB transferred on each cold run and zero transfer on each
hit, and verifies both the Client marker and an attachment exist before treating
the returned catalog as ready.

Timing starts **after Client admission** and includes User discovery, marker
hashing and revalidation, protocol exchanges, copy or retain, and the return of
the Client-visible User catalog. Fixture construction warms the OS page cache
before the timing starts. The samples use a local debug build.

Prepare matching native artifacts with the repository's normal native-test
preparer, then run the staged library harness with the exact selector printed by
`--list`:

```sh
RUSTX_SKILL_BIND_MEASUREMENT_OUT="$PWD/docs/skill-discovery/measurements/eager-bind-2026-11-30.json" \
  "$harness" measure_real_client_eager_cold_and_hit_readiness --ignored --nocapture
```

The correctness regressions cover shared linked attachments, strict cold-copy
failure and unchanged-marker reuse; real WSS proof/refusal; absolute expiry
while a physical read is held; single-flight retention; no late readiness; and
unknown mutation outcomes on both cancellation and deadline.

## Recorded observations

The [raw six-sample record](measurements/eager-bind-2026-11-30.json) was collected
on Linux x86_64 from the review working tree based on `2665278`, with current
staged Client lifecycle changes. Other development workloads were not isolated.

| Phase | Samples (ms) | Median (ms) | Payload per run |
| --- | --- | --- | --- |
| Cold copy | 390.35, 379.26, 399.63 | 390.35 | 9,437,184 bytes |
| Unchanged-marker cache hit | 29.38, 28.69, 29.70 | 29.38 | 0 bytes |

Both phases completed within the 120-second cutoff in this fixture. The
held-work regressions verify expiry and unknown outcomes independently of
these timings.

## Cold WSS with controlled propagation delay

`cold_wss_distinct_filesystem_with_twenty_ms_added_rtt_is_complete` is a routine
Linux regression with a 4 MiB attachment and a 64 KiB marker. The opt-in
`measure_400_mib_cold_wss_distinct_filesystem_at_twenty_ms_added_rtt` uses a
**400 MiB attachment plus a 1 MiB `SKILL.md`**. Its 420,478,976 raw bytes fit the
512 MiB package limit. Both cases create a fresh Client HOME in a private
`/dev/shm` directory and materialize the Host source on the ordinary temporary
filesystem. The fixture asserts distinct filesystem device IDs and an empty
Client cache. The routine case uses normal user permissions and a small tmpfs
allocation. The large case runs explicitly through `--ignored`.

The existing pinned-TLS WSS admission runs through a real loopback TCP proxy.
Each direction has an independent asynchronous reader and writer. Every arriving
buffer receives a timestamp and becomes eligible to forward after 10 ms. The
writer forwards eligible buffers at socket speed, giving **20 ms of configured
added round-trip propagation delay**. Each directional queue holds at most 128
buffers of 64 KiB per connection, plus its in-flight read/write buffers. Data and
control use two connections. The fixture requires zero producer queue-full
events and records observed queue high-water counts. Five small Client
root-identity round trips capture the actual request latency before bind timing.
The measured path carries uncompressed TLS/WSS traffic over the local link.

The timed interval includes eager Host marker capture/hash, every ordered Skill
transfer acknowledgment, and return of the Client-visible catalog. Source
materialization, TLS/process admission, RTT calibration and readback run outside
that interval. The production eager budget remains **120 seconds** from its
original start. The full fixture's separate 300-second hang guard also covers
setup and verification. Skill-only raw records are 512 KiB. Generic raw records
remain 64 KiB and the complete encoded frame remains 1 MiB. The large fixture
requires exactly **802 acknowledged Skill chunks**, comprising two marker chunks
and 800 attachment chunks.

After publication, a managed argv reader on the bound Client opens both returned
paths. It sends their sizes, filesystem identities, complete SHA-256 values and
first/last 96 bytes through the same WSS binding. The fixture requires both
entries and compares them with expectations calculated while writing the Host
source. Standalone #617 uses this Client reader because its generic ReadRange API
is workspace-relative. The paired native Read-tool proof covers the combined
absolute-path policy.

Prepare matching native artifacts, finish compilation/lint, then run the staged
library harness:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
  python3 test-support/prepare_native_tests.py -- \
  cargo test -p rustx --offline --locked --no-run --lib --jobs 4

"$harness" cold_wss_distinct_filesystem_with_twenty_ms_added_rtt_is_complete --nocapture
RUSTX_SKILL_WSS_MEASUREMENT_OUT="$PWD/docs/skill-discovery/measurements/cold-wss-400mib-20ms-2026-12-01.json" \
  "$harness" measure_400_mib_cold_wss_distinct_filesystem_at_twenty_ms_added_rtt --ignored --nocapture
```

### Measured Linux envelope, 2026-12-01

The [small record](measurements/cold-wss-small-20ms-2026-12-01.json) and
[full record](measurements/cold-wss-400mib-20ms-2026-12-01.json) retain one cold
observation per payload and five RTT calibration samples per observation.
[Provenance](measurements/cold-wss-20ms-2026-12-01-environment.json) records the
source and staged artifact hashes, profile and commands. The
[whole-fixture time output](measurements/cold-wss-400mib-20ms-2026-12-01.time)
includes source creation, admission, readback and teardown.

| Cold payload | Raw bytes | Skill chunk ACKs | Eager bind | Measured request RTT |
| --- | ---: | ---: | ---: | ---: |
| 4 MiB attachment + 64 KiB marker | 4,259,840 | 9 | 1.131 s | 23.14–25.91 ms |
| 400 MiB attachment + 1 MiB marker | 420,478,976 | 802 | 72.056 s | 32.01–35.82 ms |

Both cases completed within the unchanged 120-second eager cutoff. The full
command finished in 81.42 seconds. Its bound Client readback took 496.49 ms and
verified both complete file hashes and head/tail windows. The Host source device
was `66306` and the Client cache device was `29` in these runs.

The full proxy forwarded 561,519,772 Host-to-Client TLS bytes and 107,241 bytes in
the reverse direction, including metadata, health and readback traffic. Its
largest observed queue occupancy was 700,162 bytes. Both directions recorded
zero queue-full events, so the bounded delay queues stayed below backpressure
throughout this measured envelope.

These observations used debug builds with debug information disabled. Known
build/lint work had finished before recording. Source materialization warmed the
OS page cache, and each Client cache started empty. The runs used a shared Linux
development host. Bandwidth, storage, processor load and application scheduling
remain part of each recorded observation.
