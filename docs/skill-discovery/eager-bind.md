# Eager User Skill bind contract and measurement

The [User Skill synchronization contract](../skill-discovery.md#global-user-skills-on-a-client) defines the absolute 120-second readiness budget, attachment layouts, and sharing proof requirements.

The real WSS regression uses TLS loopback and removes owner write permission
from both the product root and collection to deny root-challenge and cache-lock
creation. It covers that failure boundary without claiming remote mount or
slow-volume performance. The local read-only Unix regression remains separate.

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
