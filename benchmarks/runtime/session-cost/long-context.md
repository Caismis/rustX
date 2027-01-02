# Frozen requests in long conversations

[Issue #774](https://github.com/Caismis/rustX/issues/774) follows up on the
[storage measurements](../storage/README.md) in #772. We measured the branch,
its parent and automatic compaction separately. They write different inputs.

On the fifth Fork at 100,000 messages, the median text turn's frozen input
fell from **20,202,804 to 105 bytes**. The complete request document went
from 20,205,262 to 2,563 bytes. Median request-start time fell from
1,234.507 to 3.234 ms. The first full snapshot read on a new connection rose
from **1.16 to 3.18 seconds**. Readers now rebuild and verify the omitted references.

Across three primary calls with automatic compaction, the input fields
shrank from 471,253 to 2,183 bytes. The full workload still had to prepare
the active messages and send them to the provider. The selection, including
the summary and its sources, survived restart.

## What repeated

At 100,000 messages the fifth Fork projected 100,005 Originals. Appending
the first text prompt brought the request to 100,006 Originals. Their 20,201,215
bytes encoded scoped message IDs, body digests and the JSON around them.
There was no Derived message. Each of the two requests in a Tool turn
froze about 20.2 MB of input. A Fork keeps history through its branch
point. Its model projection starts without the parent's active checkpoint.
Changing that choice would change what the model sees.

The synthetic parent had ten visible Originals and one manually constructed Derived
message at every size. Its provenance grew with retired history. At 100,000
messages it held 99,991 direct sources. The first request used 17,800,876
bytes. Repeating a long source list explains this case.

The Agent Loop produced a different summary. The
[checkpoint compiler](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-types/src/context/checkpoint.rs)
had already replaced the Runtime summary's direct sources with a single
checkpoint reference. The first request after compaction selected this
summary and six Originals. Its full input occupied 2,283 bytes.

## Which work can move off the write path

Pi Durable saves the [generation cutoff, model and settings](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/generation.ts#L272-L325).
The [context reader](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/context.ts#L84)
limits storage reads to the [head and tail](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/context.ts#L317).
The [scheduler](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/scheduler.ts#L949)
uses committed appends to [extend a current range or advance its head](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/context.ts#L184).
Compaction [estimates usage from the active entries](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/compaction.ts#L355)
and saves the [first retained entry](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/compaction.ts#L471) with the summary.
A restart during a request or deferred poll enters
[interruption handling](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/generation.ts#L582-L624).
Pi preserves a committed partial answer and can schedule a retry under its
policy. A later request can run hooks again. rustX also needs the exact input
that a particular attempt used for historical inspection. Both measured
binaries run rustX.

rustX must reconstruct the exact selected input after a restart. A cutoff
alone omits branch identity, skipped Assistants, dynamic edits and tool
coordinates. The [request reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/input.rs)
uses the admission transaction's verified prefix and the request's own
activation and frontier. The immutable checkpoint supplies ordinary projected
items once. For a Runtime summary the request stores the compiled summary and
any irregular prefix. Consecutive retained Originals can share the canonical
range with newly appended items. Request-local Context stays explicit.
Independent selections still use literal items and full validation.

The selected history already has an owner, a cut and a shared immutable root.
Append validation uses that root and checks additions against the transaction.
This removes the second owner number, per-append edit list and unused node
digests. Independent mutations lose the shared prefix proof. In the
x86-64 test builds, Rust's `size_of` for an
[InputNode](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-types/src/model/selected_input.rs)
fell from 136 to 104 bytes. A SelectedInputManifest went from 216 to 152
and a SelectionOrigin from 64 to 8. These sizes exclude heap allocations
reachable through a field.

One rolling digest follows the active history in its existing owner. It
covers the full ordered input and advances over appended items. An independent
digest protects the stored encoding. The reader checks both and charges the
full expanded byte count. A mismatch fails the read. The request
and start event still commit together before dispatch. Reconstructing a
request never authorizes a retry or replays an effect.

Session format 4 accepts both active input shapes. Existing acknowledged
inputs remain readable. **Older builds cannot read a range-backed request.**
Upgrade every reader together. The logical archive still carries the flat
snapshot.

The [regression tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/input_relation_tests.rs)
exercise a different activation, gaps in retained history, a foreign branch
with identical bodies, request-local additions and a superseded Code Mode
directory. The [history tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/history/tests.rs)
cover parent appends, nested ranges, physical reads and rollback. Both the
request and the paged history show the adjusted directory on the Fork.
Ordinary inherited observations retain their original bytes.

## Method

The [baseline](https://github.com/Caismis/rustX/commit/dd33d74e4174a55997d9a915af80f48411cff631)
adds measurements to `711aa34c7`. The [second build](https://github.com/Caismis/rustX/commit/8c6b3ca17ecc11fc3ac7eb38bff580aa2554fbbb)
includes the storage change. Both use the locked all-features
test profile on one Linux 7.0.0-43-generic x86_64 host with an Intel Core i9-14900K, Rust
1.100.0, Python 3.12.3, debug info disabled and CPUs 0 through 7.
The [file store](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/schema.rs) uses WAL,
NORMAL synchronous mode, 512-byte pages, a 2,000 KiB cache setting and a
7,825-page automatic checkpoint. We built serially and ran a single case at a time. The order within pairs was
before then after, after then before, before then after.

The [storage driver](../../../src/local_runtime/search/store/measurement/long_context.rs)
creates 1,000, 10,000 or 100,000 canonical messages. It installs a sparse
checkpoint at the root, creates five nested Forks, writes outside the cut
and adds a local message at each level. Each shape gets one initial selection,
one recorded warm-up per turn type and six measured text and six measured
Tool turns per trial. The initial selection and the first snapshot read on a
new connection have three observations each. The OS page cache remains warm.
The storage sample writes a full turn through SQLite without contacting a
provider. Its input counts include every request started in that turn.

The [Agent Loop driver](../../../tests/conformance/agent_loop/long_context.rs)
starts with 1,024 User messages with 3,180 filler characters apiece. The
configured window is 1,000,000 tokens. We did not measure
billable tokens. The local provider emulator checks HTTP requests through
the actual catalog, adapter and stream parser. Three primary calls straddle
one asynchronous summary. The second turn waits for activation. The driver
checks every history marker in order, the summary delivered to the next
call and the exact saved snapshots and reconstructed requests after reopening.
Each trial warms up once and measures five fresh processes per side.
The equality check compares reconstructed model requests with their saved
counterparts within each run. Across builds it checks selection shape and
the lengths of the expanded inputs and provider body text. The emulator
does not establish remote provider latency, billing or identical HTTP headers.

Each stage reports elapsed microseconds summed over its calls in one turn.
The stages overlap. `freeze` measures the conversion to a request snapshot.
`seal_history` measures incremental serialization and hashing of appended
items. It includes the initial tail. The first checkpoint traversal is part
of `projected_history`. `encode_input` includes any extra request-local items.
`hash_input` covers the stored representation and `save_request` times the
request insert. Request-start includes validation, input encoding,
hashing the stored input, inserting the document and the enclosing transaction.
The insert timer ends before the commit. End-to-end time includes other work and
the emulator in the Agent Loop. The SQLite measurements distinguish new
request document bytes, the input field alone, live bytes excluding free
pages, allocated pages and change in database plus WAL file length. Reusing
pages or a WAL can leave file length unchanged. None of these measures
physical device traffic.

The [before](long-context/before.jsonl) and [after](long-context/after.jsonl)
rows include warm-ups. Tables exclude sample `-1` for storage and `0` for
the Agent Loop. Single figures are medians. Pairs run from before to after.
Time distributions show median / nearest-rank p95 [minimum, maximum]. With
18 or fewer samples that p95 is the maximum.
Storage timings use 18 observations and Agent Loop timings use 15 per side.
Opening a storage fixture has three samples. A dash means the stage did not
run separately.

## Storage turns

| Turn | Frozen input B | Request B | Live B | File growth B |
| --- | ---: | ---: | ---: | ---: |
| Fifth Fork 1,000 text | 204,804 to 103 | 207,256 to 2,555 | 220,928 to 14,080 | 0 to 0 |
| Fifth Fork 1,000 tool | 419,326 to 206 | 427,784 to 8,664 | 456,960 to 34,304 | 300,160 to 0 |
| Fifth Fork 10,000 text | 2,022,804 to 104 | 2,025,259 to 2,559 | 2,053,376 to 14,592 | 2,052,608 to 0 |
| Fifth Fork 10,000 tool | 4,055,326 to 208 | 4,063,806 to 8,688 | 4,121,856 to 34,048 | 4,119,552 to 0 |
| Fifth Fork 100,000 text | 20,202,804 to 105 | 20,205,262 to 2,563 | 20,377,344 to 14,848 | 20,376,832 to 0 |
| Fifth Fork 100,000 tool | 40,415,326 to 210 | 40,423,828 to 8,712 | 40,768,256 to 34,816 | 40,768,000 to 0 |
| Sparse parent 1,000 text | 180,465 to 103 | 182,923 to 2,561 | 196,864 to 15,360 | 0 to 29,212 |
| Sparse parent 1,000 tool | 370,648 to 206 | 379,086 to 8,644 | 407,552 to 34,816 | 0 to 204,484 |
| Sparse parent 10,000 text | 1,782,465 to 104 | 1,784,926 to 2,565 | 1,811,968 to 15,360 | 0 to 0 |
| Sparse parent 10,000 tool | 3,574,648 to 208 | 3,583,092 to 8,652 | 3,638,272 to 34,816 | 5,448,800 to 0 |
| Sparse parent 100,000 text | 17,802,465 to 105 | 17,804,929 to 2,569 | 17,959,168 to 15,872 | 17,958,912 to 0 |
| Sparse parent 100,000 tool | 35,614,648 to 210 | 35,623,098 to 8,660 | 35,930,624 to 36,352 | 35,929,600 to 0 |

| Turn | Request-start ms before | Request-start ms after |
| --- | ---: | ---: |
| Fifth Fork 1,000 text | 11.426 / 14.253 [10.582, 14.253] | 1.764 / 1.996 [1.574, 1.996] |
| Fifth Fork 1,000 tool | 24.982 / 64.251 [23.680, 64.251] | 3.779 / 4.213 [3.430, 4.213] |
| Fifth Fork 10,000 text | 115.704 / 137.617 [95.511, 137.617] | 2.579 / 2.940 [2.287, 2.940] |
| Fifth Fork 10,000 tool | 267.266 / 486.116 [245.285, 486.116] | 4.640 / 4.912 [4.142, 4.912] |
| Fifth Fork 100,000 text | 1,234.507 / 1,290.849 [1,124.819, 1,290.849] | 3.234 / 3.616 [3.020, 3.616] |
| Fifth Fork 100,000 tool | 2,684.071 / 2,884.964 [2,451.464, 2,884.964] | 6.753 / 7.479 [6.296, 7.479] |
| Sparse parent 1,000 text | 19.529 / 43.040 [18.173, 43.040] | 1.907 / 2.491 [1.773, 2.491] |
| Sparse parent 1,000 tool | 41.014 / 48.203 [39.350, 48.203] | 4.257 / 6.330 [3.946, 6.330] |
| Sparse parent 10,000 text | 202.051 / 519.040 [191.437, 519.040] | 2.252 / 2.439 [2.089, 2.439] |
| Sparse parent 10,000 tool | 417.880 / 448.924 [380.423, 448.924] | 5.135 / 6.835 [4.685, 6.835] |
| Sparse parent 100,000 text | 2,131.403 / 2,295.325 [2,029.509, 2,295.325] | 2.632 / 2.895 [2.283, 2.895] |
| Sparse parent 100,000 tool | 4,263.320 / 4,430.354 [4,178.447, 4,430.354] | 5.535 / 7.453 [5.086, 7.453] |

| Turn | Elapsed ms before | Elapsed ms after |
| --- | ---: | ---: |
| Fifth Fork 1,000 text | 23.591 / 28.044 [21.915, 28.044] | 12.042 / 13.262 [11.521, 13.262] |
| Fifth Fork 1,000 tool | 62.478 / 104.493 [58.572, 104.493] | 36.568 / 40.648 [34.334, 40.648] |
| Fifth Fork 10,000 text | 174.957 / 202.555 [145.459, 202.555] | 42.811 / 45.742 [41.663, 45.742] |
| Fifth Fork 10,000 tool | 413.380 / 678.050 [377.761, 678.050] | 96.825 / 102.889 [94.530, 102.889] |
| Fifth Fork 100,000 text | 1,771.671 / 1,835.105 [1,612.558, 1,835.105] | 339.702 / 352.496 [332.653, 352.496] |
| Fifth Fork 100,000 tool | 3,824.492 / 4,071.297 [3,525.272, 4,071.297] | 708.853 / 765.408 [691.307, 765.408] |
| Sparse parent 1,000 text | 126.775 / 151.617 [123.899, 151.617] | 12.467 / 14.278 [11.812, 14.278] |
| Sparse parent 1,000 tool | 334.082 / 345.445 [329.480, 345.445] | 38.632 / 40.438 [36.973, 40.438] |
| Sparse parent 10,000 text | 1,126.542 / 1,495.797 [1,112.636, 1,495.797] | 14.697 / 16.004 [14.122, 16.004] |
| Sparse parent 10,000 tool | 2,855.942 / 2,936.013 [2,722.716, 2,936.013] | 44.141 / 45.896 [42.338, 45.896] |
| Sparse parent 100,000 text | 11,513.240 / 11,691.981 [11,388.286, 11,691.981] | 16.947 / 18.448 [15.495, 18.448] |
| Sparse parent 100,000 tool | 28,688.395 / 28,910.288 [28,541.541, 28,910.288] | 49.132 / 98.032 [46.145, 98.032] |

## Where the time went

These cells give medians in milliseconds at 100,000 messages. Request
encoding previously wrote the same ordered references each turn. The
largest remaining cost on the warm Fork is `load_head`. The
[fixture](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/test_support.rs)
asks for the whole head to get its revision once per request. That call
must still return every active message ID. The initial Fork selection has
100,005 active Originals. The reported Fork timing includes that cost.

The sparse parent's warm head uses the verified checkpoint identities.
It no longer walks all the hidden provenance to return ten original IDs.
A new activation or owner epoch discards that proof. A new connection
does its own verification. The wall-time improvement also
includes the changed cost of validating Tool and Context appends between
requests. The instrumented stages overlap and do not account for every
part of the turn.

| Turn | `load_head` | `projected_history` | `freeze` | `seal_history` |
| --- | ---: | ---: | ---: | ---: |
| Fifth Fork 100,000 text | 328.375 to 321.923 | 1.801 to 1.877 | 0.057 to 0.063 | — to 0.030 |
| Fifth Fork 100,000 tool | 658.260 to 660.957 | 3.896 to 4.209 | 0.110 to 0.122 | — to 0.058 |
| Sparse parent 100,000 text | 3,040.365 to 1.988 | 0.704 to 0.511 | 0.075 to 0.069 | — to 0.024 |
| Sparse parent 100,000 tool | 5,964.428 to 4.306 | 1.571 to 1.137 | 0.153 to 0.135 | — to 0.045 |

| Turn | `encode_input` | `hash_input` | `save_request` |
| --- | ---: | ---: | ---: |
| Fifth Fork 100,000 text | 480.844 to 0.031 | 156.236 to 0.005 | 301.506 to 0.665 |
| Fifth Fork 100,000 tool | 956.471 to 0.059 | 313.526 to 0.010 | 590.390 to 1.296 |
| Sparse parent 100,000 text | 1,111.373 to 0.025 | 137.839 to 0.004 | 316.773 to 0.270 |
| Sparse parent 100,000 tool | 2,218.846 to 0.043 | 279.385 to 0.010 | 571.034 to 0.531 |

## Cost of the references alone

The separate [reference probe](../../../src/local_runtime/search/store/measurement/long_context.rs)
serializes the flat Originals and then the sparse summary's source array in
memory. It hashes the resulting bytes once with SHA-256. These
[42 samples](long-context/references.jsonl) come from the second build. The
logical Rust types serialize to the same shape in both builds. Each field
and size has one discarded warm-up and six measurements. Here p95 is the
largest observation. This isolates the cost of repeating those arrays.
Neither row includes a SQLite write. The source row omits the summary
text, wrapper and active messages.

| History | Field | References | Bytes | Encode ms | Hash ms |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1,000 | originals | 1,000 | 202,001 | 4.502 / 4.602 [4.426, 4.602] | 1.659 / 1.700 [1.627, 1.700] |
| 1,000 | sources | 991 | 176,399 | 10.668 / 10.727 [10.625, 10.727] | 1.472 / 1.493 [1.438, 1.493] |
| 10,000 | originals | 10,000 | 2,020,001 | 48.103 / 48.999 [47.921, 48.999] | 16.745 / 16.934 [16.196, 16.934] |
| 10,000 | sources | 9,991 | 1,778,399 | 110.139 / 110.366 [109.917, 110.366] | 13.960 / 14.620 [13.667, 14.620] |
| 100,000 | originals | 100,000 | 20,200,001 | 491.248 / 492.408 [482.150, 492.408] | 163.214 / 166.146 [156.784, 166.146] |
| 100,000 | sources | 99,991 | 17,798,399 | 1,105.575 / 1,118.181 [1,100.439, 1,118.181] | 141.391 / 143.551 [139.071, 143.551] |

## One million token window

The first primary call selected 1,027 Originals. The second selected
1,029 and then waited for summary activation. The next call had six
Originals and a Derived summary. Their provider body texts measured
3,340,143, 3,542,401 and 212,870 bytes in both builds. Reusing a stored
range saves local work. It does not shorten the model input.

Across each set of three turns we summed the deltas, then took the median
over the 15 runs per side. New request documents fell from
489,967 to 20,900 bytes. Growth in live database pages fell from
1,449,984 to 977,408 bytes. Database and WAL growth fell from
1,959,112 to 1,469,744 bytes.
Total request-start time changed from 116.053 to 24.583 ms. Total elapsed
time changed from 4,260.864 to 4,092.717 ms.

Initial projection includes the first pass over the input. The first
request retains its extra Context items. The second can refer to the entire
verified history. After activation the request retains the compiled summary
and any noncontiguous prefix. The last input field fell from
2,283 to 1,448 bytes.
These turns did not call the separately timed `load_head` path.

| Turn | Frozen input B | Request B | Live B | File growth B |
| --- | ---: | ---: | ---: | ---: |
| Initial | 234,242 to 632 | 240,792 to 7,185 | 759,296 to 523,776 | 1,057,024 to 810,464 |
| Activation | 234,728 to 103 | 239,914 to 5,292 | 648,704 to 412,160 | 803,464 to 561,192 |
| After activation | 2,283 to 1,448 | 9,260 to 8,426 | 41,984 to 41,472 | 98,624 to 98,088 |

| Turn | Request-start ms before | Request-start ms after |
| --- | ---: | ---: |
| Initial | 20.389 / 28.462 [19.408, 28.462] | 8.857 / 11.762 [7.982, 11.762] |
| Activation | 15.446 / 22.182 [14.774, 22.182] | 4.153 / 5.567 [3.911, 5.567] |
| After activation | 79.544 / 84.350 [77.526, 84.350] | 11.450 / 12.293 [10.871, 12.293] |

| Turn | Elapsed ms before | Elapsed ms after |
| --- | ---: | ---: |
| Initial | 721.061 / 750.235 [710.376, 750.235] | 717.362 / 740.761 [704.561, 740.761] |
| Activation | 3,268.771 / 3,307.937 [3,252.875, 3,307.937] | 3,246.753 / 3,276.001 [3,220.877, 3,276.001] |
| After activation | 270.568 / 277.949 [256.066, 277.949] | 127.902 / 132.352 [123.495, 132.352] |

| Turn | `projected_history` | `freeze` | `seal_history` |
| --- | ---: | ---: | ---: |
| Initial | 316.791 to 322.161 | 0.437 to 0.427 | — to 6.968 |
| Activation | 245.266 to 246.590 | 0.440 to 0.424 | — to 0.071 |
| After activation | 1.199 to 1.196 | 0.390 to 0.382 | — to 0.044 |

| Turn | `encode_input` | `hash_input` | `save_request` |
| --- | ---: | ---: | ---: |
| Initial | 5.787 to 0.080 | 2.018 to 0.012 | 2.120 to 0.212 |
| Activation | 5.691 to 0.035 | 2.009 to 0.005 | 1.952 to 0.277 |
| After activation | 0.094 to 0.109 | 0.023 to 0.016 | 0.228 to 0.228 |

### Document and page growth at the largest sizes

The first two columns after the label measure different quantities. Document
bytes count all newly allocated document IDs, including the request. Net
allocated pages also reflect reuse and page-level overhead. File length
includes the WAL and can grow in large steps. Unless marked p95, each cell gives the median
of the per-turn deltas in bytes.

| Turn | New documents | Allocated pages in bytes | File growth p95 |
| --- | ---: | ---: | ---: |
| Fifth Fork text | 20,205,262 to 2,563 | 20,377,344 to 14,848 | 20,379,648 to 0 |
| Fifth Fork tool | 40,423,828 to 8,712 | 40,768,256 to 34,816 | 40,772,608 to 0 |
| Sparse parent text | 17,804,929 to 2,569 | 17,959,168 to 15,872 | 17,959,936 to 0 |
| Sparse parent tool | 35,623,098 to 8,660 | 35,930,624 to 36,352 | 35,936,256 to 0 |
| Initial | 523,271 to 289,664 | 955,904 to 720,384 | 1,057,024 to 810,464 |
| Activation | 595,431 to 360,809 | 447,488 to 210,944 | 803,464 to 561,192 |
| After activation | 14,163 to 13,329 | 40,448 to 39,936 | 98,624 to 98,088 |

## Opening history

Initial head and projection calls are sequential on the same fixture.
The separate snapshot timing starts after opening a new store on that
database. It reads one complete snapshot and excludes connection setup.
The expanded byte column refers to the first text request, including the
warm-up prompt. Subsequent turns see a growing tail.

On a fresh history owner the first projection builds a digest alongside
the selection. A later snapshot lookup has to read the referenced range
or checkpoint, reconstruct each Original's scoped identity and verify
the full input. This increases explicit history-read latency even when
SQLite can serve the pages from memory. At 100,000 messages the sparse
parent's full snapshot took 1.46 to 4.13 seconds. The active selection is
short but this synthetic summary still has 99,991 sources.

The final table times two consecutive operations after reopening the
Agent Loop store. The first loads all three snapshots. The second
reconstructs all three requests through the store and compares them
with those saved before restart. The second operation reads the snapshots
again. These figures exclude opening the store and do not predict startup
latency for a user who never opens those requests.

| Corpus | Initial head ms | Initial projection ms | Snapshot read ms | Expanded B |
| --- | ---: | ---: | ---: | ---: |
| Fifth Fork 1,000 | 2.581 to 2.536 | 71.603 to 75.921 | 13.394 to 36.653 | 203,215 |
| Fifth Fork 10,000 | 31.988 to 31.082 | 635.921 to 684.956 | 119.650 to 307.928 | 2,021,215 |
| Fifth Fork 100,000 | 327.142 to 321.841 | 6,633.175 to 7,223.950 | 1,162.579 to 3,177.104 | 20,201,215 |
| Sparse parent 1,000 | 33.392 to 32.369 | 156.938 to 170.711 | 17.585 to 45.158 | 178,876 |
| Sparse parent 10,000 | 296.840 to 289.197 | 1,531.164 to 1,651.740 | 142.262 to 408.501 | 1,780,876 |
| Sparse parent 100,000 | 3,017.817 to 2,895.353 | 15,309.087 to 16,463.663 | 1,462.458 to 4,130.928 | 17,800,876 |

| Restart | Before ms | After ms |
| --- | ---: | ---: |
| Three snapshots | 22.875 / 33.154 [22.308, 33.154] | 127.222 / 130.069 [126.551, 130.069] |
| Three requests | 601.284 / 606.365 [597.575, 606.365] | 690.759 / 696.741 [687.349, 696.741] |

## Recovery and isolation checks

The [process death cases](../../../tests/boundary/durable/process_death/conformance.rs)
kill the process just after the tenth request start commits and kill the
resumed process after it settles. The tenth snapshot and the request
reconstructed from it must remain equal across both reopens. Another case
kills a process after compaction. It reconstructs both the original and
summarized requests and checks that the same instructions and Skill
revision still apply. The [request tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/input_relation_tests.rs)
read old snapshots after activating a different checkpoint. They exercise
selections with equal lengths and different roots, forged scope, edited
content and gaps. An expanded input fits at its exact byte limit. One byte
less fails. A reader cannot use the size of the shorter stored form to
admit the full selection.

The [write test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/turn_write_work_tests.rs)
uses a different small fixture. It records 135 WAL frames for text and 289
for a Tool turn, down from 141 and 321. The commit counts remain seven and
thirteen. Timing does not enter that assertion.

## Reproduce the comparison

Use Bash on the same host with the [storage prerequisites](../storage/README.md).
Keep both exports available until all runs finish. The driver starts fresh
databases and requires the local provider. It refuses to overwrite raw logs.

```bash
set -euo pipefail
before=dd33d74e4174a55997d9a915af80f48411cff631
after=8c6b3ca17ecc11fc3ac7eb38bff580aa2554fbbb
out=$(mktemp -d)
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_INCREMENTAL=1 RUST_TEST_THREADS=1 RUSTX_REQUIRE_PROVIDER_EMULATOR=1
for side in before after; do
    mkdir "$out/$side"
    git archive "${!side}" | tar -x -C "$out/$side"
    (cd "$out/$side" && PYTHONPATH=test-support python3 benchmarks/runtime/storage/build.py "$out/bin/$side")
done
compare=$PWD/benchmarks/runtime/storage/long_context.py
cd "$out/after"
export PYTHONPATH=$PWD/test-support/fake-provider/src
nice -n 10 taskset -c 0-7 python3 -B "$compare" collect "$out/bin" "$out/raw"
python3 -B "$compare" export "$out/raw" "$out/paired" > "$out/report.tsv"
nice -n 10 taskset -c 0-7 "$out/bin/after/rustx/tests" --test-threads=1 --ignored --nocapture measure_reference_cost > "$out/references.log"
sed -n 's/^.*reference \({.*}\)$/\1/p' "$out/references.log" > "$out/paired/references.jsonl"
test "$(wc -l < "$out/paired/references.jsonl")" -eq 42
```

The `loop/total` rows sum each run's three turns before computing quantiles.
Use the report script at the repository root with the published samples to
recompute the paired statistics.

```bash
python3 -B benchmarks/runtime/storage/long_context.py report benchmarks/runtime/session-cost/long-context
```
