# Request preparation

The baseline was [07734bcd](https://github.com/Caismis/rustX/commit/07734bcd6afe8a0710aa11538e47c2a9856ef0d1).
The product fixture used the identical native sources at bc9805f54. The intervening
changes only affected the Web Console and measurement records. The measured implementation was
[18edd468a](https://github.com/Caismis/rustX/commit/18edd468a5be7b003f4e82544a62b27693a56dce).
Both runs used an Intel Core i9-14900K, 125 GiB of RAM, Linux 7.0.0-43-generic,
Rust 1.100.0, Python 3.12.3 and strace 6.8. The test profile had debug info off.
Timing results apply to this host and profile. Cells with four values give
median, nearest-rank p95, minimum and maximum, in that order.

## Results

The largest input improvement came from accepting a Responses continuation.
At 100K tokens the adapter previously revisited the accepted history. It now
checks the stored fingerprint at the covered length. Projected bytes hashed
fell from 400,504 to 992 and message visits from 420 to 16. Median preparation
CPU fell from 12.026 to 0.474 ms. Wall p95 fell from 12.152 to 0.563 ms.
The HTTP body stayed at 777 bytes.

Median elapsed preparation in milliseconds, baseline → candidate

| Operation | 10K tokens | 50K tokens | 100K tokens |
| --- | ---: | ---: | ---: |
| Responses continuation | 1.540 → 0.341 | 6.232 → 0.442 | 12.028 → 0.474 |
| Responses append | 0.314 → 0.340 | 0.435 → 0.435 | 0.506 → 0.480 |
| Chat Completions append | 0.325 → 0.276 | 0.423 → 0.406 | 0.470 → 0.473 |
| Anthropic Messages append | 0.345 → 0.367 | 0.476 → 0.459 | 0.541 → 0.526 |

Ordinary appends had five fewer message visits per request. Both builds
already encoded only four new items. The elapsed differences are mixed and
small, including increases of 27 and 22 µs at 10K tokens. There is no clear
speedup here. Unchanged retries at 100K went from one visit to zero.
Cold medians at 100K remained near 40 ms. All 75 combinations passed the
adapter oracle and all 27 external request digests matched.

With 1,000 MCP tools, median CPU for an unchanged catalog contract fell
from 26.782 to 0.016 ms. Hiding one method cost 3.089 ms, down from
26.811 ms. Cloning the tool list fell from 3.634 to 0.094 ms. Initial
contract preparation stayed around 26 ms. At 50 tools it rose from 1.341 to
1.371 ms. The initial calculation retains immutable digests in the current
snapshot. Filtered views still traverse the visible tools.

### Two Sessions sharing a Workspace

The table gives median elapsed milliseconds for each complete phase. Attachment
starts the two Sessions together. Cold covers the first turn. A single edit
includes waiting for the update in both Sessions and completing the next turn.

| Skills / tools | Attachment | Cold | Unchanged | Single edit |
| --- | ---: | ---: | ---: | ---: |
| 10 / 50 | 294 → 249 | 303 → 308 | 186 → 186 | 455 → 466 |
| 100 / 200 | 693 → 440 | 540 → 418 | 219 → 200 | 961 → 616 |
| 500 / 1,000 | 2,133 → 1,250 | 1,008 → 925 | 367 → 312 | 3,049 → 1,485 |

With 500 Skills, server CPU for an edit fell from 2.63 to 1.40 seconds.
Elapsed p95 fell from 3,098 to 1,558 ms. For the smallest directory, the first
turn and edit got slightly slower. Attachment had one 1,349 ms baseline
outlier. The comparisons combine Skill discovery, MCP, two local provider
exchanges per turn and runtime work. They cannot attribute the entire
difference to a single change.

The five unchanged turns needed no Skill RPCs on either build. During the
single edit both builds read the same number of local marker bytes. The
new check avoided retransferring and parsing every unchanged marker. Each
row below covers the complete edit interval in one separate traced run.

| Skills | Requests | Header ranges | Sent + received bytes | Local marker bytes |
| --- | ---: | ---: | ---: | ---: |
| 10 | 264 → 34 | 40 → 1 | 113,908 → 36,282 | 2,228 |
| 100 | 2,424 → 78 | 400 → 1 | 1,070,428 → 277,990 | 23,108 |
| 500 | 12,036 → 290 | 2,000 → 1 | 5,326,780 → 1,358,726 | 119,108 |

At 500 Skills, 252 of the 290 requests checked revisions. One marker needed
a new transfer. The Client still visited the directory and read prefixes
locally. The number of watches after the edit was 15, 105 and 505, respectively,
on both builds. It fell to zero on every close.

### Memory and repeated edits

[Stress results](stress.tsv) show one run per case with 100 Skills and 200
tools. Each run covers 54 turns, two Sessions and one catalog fetch of 25
pages. CPU is cumulative process time. RSS columns show the final sample in
MiB, except for peak RSS. The file column counts resident file mappings.

| Workspace | Server CPU, s | Peak RSS | Final RSS | Anonymous | File |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fixed | 19.99 → 18.06 | 236.0 → 247.8 | 235.5 → 247.7 | 62.3 → 61.7 | 173.1 → 186.0 |
| Changing | 49.35 → 35.92 | 272.1 → 280.4 | 270.8 → 278.7 | 98.3 → 93.5 | 172.6 → 185.2 |

The candidate used more resident memory. File mappings account for most of
the difference in these samples. The anonymous figures include allocator
retention and growing conversation history. In the changing run they grew
from 55.3 MiB at turn 9 to 84.4 at turn 25 and 93.5 at turn 54. The baseline
grew from 54.8 to 91.2 to 98.3 MiB at the same points. Another run before the
RSS split measured peak RSS of 269.2 → 288.9 MiB and CPU of 49.11 → 36.20 s.
The memory delta varies between processes. These finite runs do not establish
a steady-state heap bound.

Each Workspace owner retains one published marker map. A refresh constructs
one replacement and publishes only the markers still visited. A cancelled
waiter cannot discard the live map. The MCP catalog holds one digest per
method and one for the full view. Filtering a catalog does not accumulate
entries for past visibility policies.

## What gets reused

| Input change | What the next request checks |
| --- | --- |
| Retry or append | The immutable prefix must match. Count, validate and encode the suffix. Frame the full body when the protocol requires it. |
| Accepted native output | Identify the exact Assistant with provider state. Check its accepted fingerprint and the digest at its covered length before sending a delta. |
| Edit, fork or selection | A changed or missing prefix invalidates the affected preparation. Equal lengths or message IDs alone prove nothing. |
| Compaction, summary or steering | The projected messages and order must still match. Request-only feedback stays specific to this request. |
| System, model, protocol or tools | Reapply the invocation profile, framing, tool declarations and budget. The semantic history digest grants no model permission. |
| Images | Count current User and Tool references during modality admission. Bind media on this request. Assistant images require support but consume no input slot. |
| Workspace Skill | Check the machine, Workspace registration, physical directory, configured roots, pair generation, current membership, ignores, Client revision and prefix bytes. Reapply precedence, visibility and the metadata budget. |
| MCP tools | Only a compatible immutable catalog can share a schema or method digest. Recheck exposure for Direct, Hybrid and CodeOnly and admission at invocation. Revocation, replacement or reconnect fences earlier observations. |

### Same-length edits

The first implementation compared only file metadata. A writable mapping
changed a description on an already dirty page without changing either file
timestamp. A second file triggered a refresh. A new Session still saw the old
description while a cold start saw the new one. Three independent runs
reproduced the difference. With a raw prefix digest, five subsequent runs
returned the current description.

[The regression fixture](mapped.py) checks a new Session after the original
Session observes a resource change. It includes a byte order mark and CRLFs.
The second case puts more than 1 MiB in each of two headers, so the Client must
check them in separate batches. The digest covers bytes before normalization.
An edit outside the read prefix has no bearing on the cached header. Reading
the Skill body follows the normal file path. Discovery still needs a refresh
trigger. A mapped write with no filesystem notification need not prompt an
immediate update in an idle Session.

### Selected input

[Input measurements](input.tsv) separate mutation, freeze and hash, budget,
and adapter preparation. The fixture builds 20, 100 or 200 alternating messages,
then pads the User messages to an exact 10,000, 50,000 or 100,000 tokens under
`DefaultTokenEstimator`, including the system prompt and tool declaration.
These are local budget units. Each case starts from a newly prepared seed except
the cold case. Cold starts with a message vector and includes creating the
selection. The sample compares the digest, budget and every encoded byte with
a fresh construction after the clock stops.

The append adds a User message, tool call, tool result and final Assistant
message. The edit replaces the first message. Branch retains the first half and
appends. Compact keeps the last eight messages behind a new message. Other cases
change the model name, a tool schema or the native continuation. The continuation adds an
accepted Responses output and another User message. The request still pays
for its new suffix and for any required full encoding. `visits` counts observed
message reads across stages. `encoded_bytes` measures adapter work on individual
items. `wire_bytes` is the final body size.

[HTTP requests](wire.tsv) exercise the real model catalog, adapter, HTTP client,
stream parser, Agent Loop and file read through the external fixture. These
use a single 40,000, 200,000 or 400,000 byte User text and scripted usage.
Each exchange checks the complete history or an exact Responses delta, tool
identity, result and order. Each body must contain its actual temporary
workspace path once. Only that path is replaced with `<workspace>` before
comparing SHA-256 digests of the HTTP body. No headers or credentials are
recorded. Mutation cases above are checked at the adapter boundary.

### Workspace and MCP

[Workspace runs](workspace.tsv) start two Sessions concurrently on the same
Workspace. Each turn searches the fixture catalog. Both HTTP requests in each
turn must carry every initial Skill name, description and path in order, plus the latest
update for that Session. The second request must include the correct search
call ID and result. Temporary paths with non-ASCII characters, quotes and
ampersands are compared after decoding. In separate runs, replacing the first
edit with its old value or changing an unrelated description on the second
request caused the fixture to fail.
After both Sessions observe a priming edit, the test waits for two quiet
half-second CPU samples before starting five unchanged turns. The edit,
rename, delete and restore phases wait for both resource revisions to change.
Deletion requires a new unavailable notice in history. The initial system
inventory stays immutable. `refresh_ms` includes observing both revisions with
100 ms polling. `turn_ms` includes two local HTTP exchanges and a Tool call.
`interval_ms` covers the whole phase. Server CPU uses scheduler ticks at 100 Hz.
RSS and peak RSS are for the server process.

[Exchange counts](trace.tsv) come from separate runs with a six-second idle
interval. The trace matches Workspace requests containing `.agents/skills` to
replies on the peer Unix socket. Byte counts cover JSON frames. They exclude
remote transport framing. A successful range read can open a marker twice.
A revision check reads the covered prefix locally and sends a boolean result.
The match counts include missing ignore files. Each fixture header fits in one
range read, so a successful transfer corresponds to one new parse. Reusing a
header still costs a local read. The watch count tracks inotify registrations
in the traced processes, including shared roots.
Closing the fixture must release all tracked watches.

[Catalog digests](catalog.tsv) measure an initial all-tools view, the same view
again, a view hiding one method and a restored view. The fixture compares
contracts across builds. [Schema clones](clone.tsv) measure cloning one
canonical tool list separately from catalog loading. [Long runs](stress.tsv)
alternate two Sessions for 54 turns. After priming, one Workspace stays fixed
and the other goes through four mutations and 40 more edits. The second turn
after the first edit checks the other Session. Summed process RSS can count
shared pages more than once.

## Verification

The execution protocol and server suites passed 203 tests. The execution
client passed 433, with five opt-in tests or child fixtures ignored. The
provider suite passed 213 and ignored six, including five live network tests.
The HTTP comparisons use the external fake provider. They make no calls to
a paid model. Workspace formatting, Clippy across all targets and features
with warnings denied, and the production feature graph check passed.
The shared types passed 403 tests. The combined adapter, Skill, MCP, Code
Mode, capability and lifecycle filters passed 650, with 20 opt-in cases
excluded from that invocation. The three process-death scenarios also passed
15 consecutive rounds on the final test harness.

The integration run also exposed ordering assumptions in older tests.
A held attachment may already have a replacement when its timeout fires.
A previous settlement can still be in the observer queue after submission.
The checks now verify the live replacement and the exact accepted Attempt.
The managed Python selection lock is explicitly released when the editor
operation ends, even if a child still has a duplicated descriptor.

Process-death tests exercise recovery of a delegated Agent. The test HTTP
server now survives the restart, so the resumed script sees its original
provider address. Previously the harness rewrote that address on restart
and could trigger a legitimate environment mismatch on either build.
The reopened parent waits for adoption of the matching report before
checking that further restarts add no journal entries. SubagentLifecycle
and RecoveryComposition passed the paired TLC and Lean checks with
8,888 and 528 distinct states respectively, plus 24 Rust witnesses.

McpLifecycle, McpRequest and AgentLoop passed the paired TLC and Lean
checks with 7,121, 53 and 2,708 distinct states and 29 Rust witnesses.
Removing each of three guards in an isolated build failed the corresponding
witness. Restoring the guards passed all three.

All 20 private mount tests for Session configuration passed on Linux.
Four older expectations also failed on the baseline. The updated tests check
the invalid Skill diagnostic, withdrawal of invalid or unreadable Workspace
roles without exposing shadowed User roles, and recovery after repair.
The HTTP fixture resolves a Workspace MCP method through Code Mode. On a
header change, it checks the request at the server, the new Workflow binding
digest and the absence of the Client credential from the exported catalog.
The invalid Skill watch case also passed 25 consecutive runs.

The broader `sh test-support/prove_execution_mount_view.sh` run passed all 43
checks across 26 invocations. Both Managed Python cases read the published
generation and source snapshot from the Client installation record. The
checks verify the same source bytes after Session deletion and shutdown.

## Reproduce

Use two clean source directories for the revisions above. The measurements
live only in the library test harness. Copy the two `measurement.rs` files
to their matching paths in the baseline. Append `mod measurement;` to
`src/model/adapter/cache/tests.rs` and `#[cfg(test)] mod measurement;` to
`src/tools/code_mode/directory/guidance.rs` in that directory. Leave product
code unchanged. The Python runners come from the measurement revision.

Run the following in each directory with `BINS` set to one shared absolute
output directory and `SIDE` set to `before` or `after`. Use the same toolchain
and profile on both sides. The setup command places the execution helpers
beside the native test harness.

```bash
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=1 RUSTX_REQUIRE_PROVIDER_EMULATOR=1
args=(cargo test --locked -p rustx --all-features --lib --no-run)
python3 test-support/prepare_native_tests.py -- "${args[@]}"
harness=$("${args[@]}" --message-format=json | python3 -c '
import json, sys
print(next(j["executable"] for j in map(json.loads, sys.stdin)
           if j.get("executable") and j["target"]["name"] == "rustx"))')
mkdir -p "$BINS/$SIDE"
cp "$harness" "$BINS/$SIDE/tests"
for name in rustx rustx-execution-client workflow-renderer interactive-supervisor \
            bash-supervisor rustx-code-mode-worker; do
    cp "$(dirname "$harness")/$name" "$BINS/$SIDE/"
done
```

From the measurement revision, run on Linux with free CPUs 4, 12 and 13.
Choose equivalent CPU IDs in the script if needed. Keep raw traces in a
private scratch directory. They include local paths and synthetic requests.

```bash
raw=$(mktemp -d)
bash benchmarks/runtime/preparation/collect.sh "$BINS" "$raw"
python3 benchmarks/runtime/preparation/report.py "$raw" "$raw/tables"
```

For each native fixture, three rounds alternate which executable runs first.
Each round discards one warmup and records five samples per case on CPU 4.
The Workspace fixture uses CPUs 12 and 13. It discards a complete round and
alternates ordering over five measured rounds with new processes and homes.
The five unchanged turns in each process share state. Stress, wire and trace
checks run once per case and build. They measure sequence behavior, body
identity and counts. They do not supply latency percentiles.
