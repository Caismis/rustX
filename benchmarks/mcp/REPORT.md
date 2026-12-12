# §14 MCP Code Mode benchmark report

## Strict Direct admission at `4d777a064`

Direct finished a single cold query sooner at both widths. The first provider request showed a different pattern. With 16 tools, its median was 405.6 ms for Direct and 441.6 ms for Code Mode. With 64 tools the respective medians were 483.5 and 352.0 ms. Deferring discovery moves work to the first tool access. These five repetitions on a shared Linux development host cannot predict production latency.

The [16-tool capture](admission-16.json.gz) and [64-tool capture](admission-64.json.gz) compare `17f4e494f` with `4d777a064` after Direct began rejecting incomplete catalogs. All 210 Attempts completed. Comparable phases matched on business call count, payload hashes and answers. The parallel task made four calls and returned `[84, 85, 86, 87]` in each variant. Result messages visible to the provider totaled 54,908 bytes for Direct and 28 bytes for Code Mode. Current Direct exposed 20 and 68 definitions. Code Mode exposed four at both widths. Neither unused sources nor `sources()` generated MCP traffic.

The table gives milliseconds from phase start through settlement, P50 / P95. Each cell covers five trials. Nearest-rank P95 therefore equals the largest observation. The process traces later in this report cover an earlier revision.

| Width and task | Base Direct | Direct | Code Mode |
| --- | ---: | ---: | ---: |
| 16 cold small | 567.6 / 1364.3 | 505.8 / 1035.8 | 760.0 / 1796.7 |
| 16 warm small | 274.9 / 933.6 | 257.6 / 994.0 | 450.4 / 3822.8 |
| 16 reload small | 283.7 / 308.4 | 282.0 / 339.6 | 433.5 / 568.4 |
| 16 warm serial | 428.9 / 909.4 | 420.7 / 2860.0 | 462.4 / 1087.8 |
| 16 warm parallel | 523.0 / 1002.7 | 510.9 / 1199.8 | 516.8 / 1430.2 |
| 16 restart small | 614.4 / 2704.1 | 610.4 / 648.8 | 783.6 / 911.6 |
| 64 cold small | 600.2 / 613.1 | 605.0 / 632.5 | 676.2 / 711.5 |
| 64 warm small | 331.4 / 366.6 | 331.2 / 340.2 | 430.8 / 443.9 |
| 64 reload small | 346.9 / 361.5 | 359.0 / 399.4 | 465.6 / 483.0 |
| 64 warm serial | 527.3 / 551.0 | 527.3 / 540.0 | 479.3 / 494.2 |
| 64 warm parallel | 573.9 / 627.8 | 572.9 / 647.8 | 522.6 / 567.1 |
| 64 restart small | 646.3 / 666.2 | 649.9 / 673.1 | 749.0 / 758.6 |

## Verification after catalog invalidation fixes

At `79d704eeb540e80ffa729caee04a5349791fdc9a`, the first model request came earlier with Code Mode, but a single cold query finished later. For 16 tools, the median time to the first request was 341.1 ms with Code Mode and 396.8 ms with Direct. With 64 tools it was 323.5 and 450.2 ms respectively. The two unused-source scenarios, including `sources()`, sent zero MCP requests in all trials.

All 210 Attempts completed against the same `17f4e494f` baseline used below. Every comparable task matched on business request count, per-key payload hashes and final answer. Four parallel calls returned `[84, 85, 86, 87]` in each variant. The final result messages totaled 54,908 bytes with Direct and 28 with Code Mode. Increasing the fixture width from 16 to 64 raised current Direct model definitions from 20 to 68. Code Mode kept four definitions at both widths.

The table gives phase-to-settlement P50 / P95 in milliseconds. Five repetitions make the nearest-rank P95 the slowest sample. The shared host also ran regression tests. One-minute load ranged from 3.81 to 6.27 at width 16 and 3.91 to 5.20 at width 64. The slowest 16-tool Direct serial and parallel trials spent 8,661 and 11,306 ms respectively before the first model request. Both delays preceded the first MCP listing. The captures do not establish the cause or predict production tail latency.

| Width and task | Base Direct | Current Direct | Current Code Mode |
| --- | ---: | ---: | ---: |
| 16 cold small | 489.9 / 538.5 | 495.4 / 516.4 | 654.9 / 689.0 |
| 16 warm small | 247.0 / 398.7 | 251.6 / 282.2 | 414.2 / 445.3 |
| 16 reload small | 251.5 / 261.7 | 285.7 / 1216.8 | 431.8 / 436.2 |
| 16 warm serial | 370.1 / 391.8 | 393.5 / 8883.0 | 447.5 / 475.8 |
| 16 warm parallel | 482.9 / 486.6 | 470.0 / 11653.0 | 502.0 / 551.2 |
| 16 restart small | 575.1 / 580.5 | 572.2 / 584.5 | 732.2 / 817.4 |
| 64 cold small | 548.5 / 4745.3 | 568.2 / 1023.0 | 636.8 / 1145.5 |
| 64 warm small | 319.7 / 801.3 | 323.6 / 764.2 | 413.9 / 790.9 |
| 64 reload small | 329.3 / 414.2 | 332.9 / 349.6 | 437.4 / 465.8 |
| 64 warm serial | 458.0 / 985.1 | 465.6 / 957.6 | 456.8 / 486.5 |
| 64 warm parallel | 537.0 / 2690.4 | 537.0 / 1033.1 | 485.5 / 513.7 |
| 64 restart small | 613.8 / 617.9 | 621.4 / 773.0 | 712.7 / 729.8 |

The [16-tool](verified-16.json.gz) and [64-tool](verified-64.json.gz) captures include each observation, timing boundary and executable hash. The current Server SHA-256 was `5a18e6f222a782acac9ab7c8482ecd950f8ecc2fb0315113e3d36e40a36d3d26`. The separate process and catalog diagnostics below describe the earlier build only.

## Earlier comparison at `c09d7d645`

**Production latency remains inconclusive.** In the matched dev builds, Code Mode reached the first provider request earlier at the median for a cold small query, then took longer to settle it. With 16 tools at the used source, integrated Direct took 488.0 ms at P50 and Code Mode took 680.1 ms. Code Mode deferred discovery until after the first model response, kept its model schema at four tool definitions at both tested catalog widths, and reduced provider-visible bytes for the parallel task from 54,908 to 28. Every compared business payload and final answer matched. The serial and parallel timings varied with catalog width and host load.

## Revisions and evidence

| Build | Product revision | App Server protocol | Server SHA-256 |
| --- | --- | ---: | --- |
| Base | `17f4e494f8336c8b6685be7e000ab43c4e5e2b53` | 88 | `6755ecf897a78aaa6f68b10c580f5eacfb8bf317a414009e3b49038de0a34dbc` |
| Integrated | `c09d7d6453b153b0d28f9eb0cd168dc2afa05541` | 89 | `8bb6ad8168ec0595065cf9d3d4f10fab8e4dc51b20d01412cbf7851acae42a1f` |

Both product trees were clean at build time. The `source_changes` field for the integrated checkout reflects benchmark harness edits present at capture time. Builds used Rust and Cargo 1.100.0, `dev --locked --all-features` and identical [serial build settings](README.md). The integrated build added the real Code Mode worker beside its server. Both sets retained their own Execution Client, `workflow-renderer`, and supervisors. Binary, companion, lockfile and harness hashes are in each comparison capture. The server accepted each checkout's negotiated wire version using the same turn and observation calls.

| Capture | Contents | SHA-256 of uncompressed JSON |
| --- | --- | --- |
| [16-tool comparison](comparison-16.json.gz) | 15 trials, 105 settled Attempts | `977a09d9e5e4705b9a461ab0d6f89ea8d0e5896157db4bb6e7acb7e4ae11ed5e` |
| [64-tool comparison](comparison-64.json.gz) | 15 trials, 105 settled Attempts | `e17026b30fac1b7ffbc5b63ad938f88caf097589a51e30cf311220a4c1896d26` |
| [Catalog diagnostic](catalog-probe.json) | Native paged catalog requests and the peer barrier | `e582daacc45c193b02cd77fdd6848156c40e0afb477ae670db04aa976f4fd922` |
| [Process diagnostic](process-profile.json.gz), [system call traces](process-traces.tar.gz) | One instrumented trial per variant, worker exec and reaps, sampled RSS | `9f9f5ae88477c6dd65c8c24dc6cf9a17f9f7719aed4f0cd3f255e948adc2e3e2` |

The captures are loadable with `gzip.open(path, "rt")` and `json.load()` in Python. The machine was a shared 32-logical-CPU Intel Core i9-14900K on Linux 7.0.0-43, with Python 3.12.3 and `websockets` 10.4. One-minute load before and after trials ranged from 1.53–2.92 at width 16 and 2.48–3.25 at width 64. The builds were finished before the measurements. Trials rotated the order of the three variants and ran one at a time. Each started with its own HOME, runtime root and fixture. Cold means a fresh App Server process and its application caches. The host filesystem cache was shared. Cold, warm, reload and restart phases are defined in the [harness instructions](README.md).

## Latency

Phase-to-settlement starts before Conversation creation or resume and ends on native `attempt_settled`. The process restart and pre-reload eviction wait have separate timestamps. Entries are **P50 / P95 [min–max] in ms**, with five independent trials per variant and width. Nearest-rank P95 at this sample size is the maximum.

| 16 tools at the used source | Base Direct | Integrated Direct | Integrated Code Mode |
| --- | ---: | ---: | ---: |
| Cold small | 482.5 / 489.9 [476.9–489.9] | 488.0 / 510.2 [468.4–510.2] | 680.1 / 703.4 [658.4–703.4] |
| Warm small | 267.0 / 306.7 [244.4–306.7] | 280.6 / 293.9 [248.5–293.9] | 455.8 / 484.8 [445.7–484.8] |
| Reload small | 262.0 / 304.7 [248.7–304.7] | 269.8 / 310.5 [242.5–310.5] | 456.5 / 468.8 [435.0–468.8] |
| Warm serial | 415.7 / 429.4 [347.3–429.4] | 422.0 / 435.6 [382.2–435.6] | 506.5 / 525.1 [431.2–525.1] |
| Warm parallel | 486.2 / 544.0 [445.2–544.0] | 477.5 / 503.7 [428.3–503.7] | 520.8 / 606.8 [512.7–606.8] |
| Restart small | 545.4 / 567.3 [519.0–567.3] | 538.2 / 560.1 [516.1–560.1] | 726.4 / 787.7 [698.2–787.7] |

| 64 tools at the used source | Base Direct | Integrated Direct | Integrated Code Mode |
| --- | ---: | ---: | ---: |
| Cold small | 546.0 / 557.6 [535.5–557.6] | 573.1 / 1232.2 [556.9–1232.2] | 681.5 / 1070.4 [653.3–1070.4] |
| Warm small | 335.4 / 368.7 [306.2–368.7] | 328.8 / 956.5 [312.7–956.5] | 457.4 / 1081.3 [411.5–1081.3] |
| Reload small | 330.7 / 341.9 [316.0–341.9] | 356.6 / 381.1 [319.0–381.1] | 471.2 / 513.0 [429.4–513.0] |
| Warm serial | 463.2 / 497.7 [438.9–497.7] | 533.6 / 908.8 [464.4–908.8] | 514.1 / 1020.7 [440.4–1020.7] |
| Warm parallel | 534.4 / 584.9 [500.4–584.9] | 599.3 / 1036.9 [516.5–1036.9] | 504.2 / 1119.5 [493.7–1119.5] |
| Restart small | 591.6 / 601.2 [578.3–601.2] | 613.5 / 744.6 [598.7–744.6] | 751.3 / 902.6 [720.6–902.6] |

| Width-16 process and response stages, P50 / P95 ms | Base Direct | Integrated Direct | Integrated Code Mode |
| --- | ---: | ---: | ---: |
| Initial Server spawn to authenticated initialize | 81.9 / 96.0 | 92.6 / 97.5 | 101.0 / 112.4 |
| Replacement Server spawn to authenticated initialize | 79.6 / 104.7 | 77.4 / 97.1 | 76.4 / 104.1 |
| Detach request to observed eviction | 1333.2 / 1338.2 | 1331.5 / 1349.8 | 1945.4 / 1950.9 |
| Cold small, phase to first model request | 385.8 / 396.8 | 381.5 / 409.4 | 340.1 / 355.7 |
| Cold small, phase to first SSE chunk | 386.0 / 397.2 | 381.7 / 409.6 | 340.2 / 355.8 |
| Cold small, phase to first MCP list request | 129.0 / 135.3 | 118.7 / 140.3 | 485.6 / 504.2 |
| Cold small, phase to first business request | 436.1 / 450.1 | 432.6 / 459.6 | 501.2 / 513.7 |
| Cold small, last text chunk to native settlement | 16.1 / 18.3 | 12.8 / 19.2 | 14.5 / 24.7 |

| Dedicated cold Code Mode phases, P50 / P95 ms | 16 tools | 64 tools |
| --- | ---: | ---: |
| Unused, phase to settlement | 338.3 / 370.2 | 346.5 / 371.2 |
| `sources()`, phase to settlement | 646.2 / 676.3 | 624.0 / 634.8 |
| First `api()`, phase to settlement | 657.5 / 686.8 | 638.5 / 674.7 |
| First `api()`, outer tool-call chunk to next model request with its result | 305.3 / 321.7 | 282.8 / 311.2 |

The first SSE chunk is a deterministic provider write and can carry a tool delta. It serves as a first-token timing proxy, and the raw data separately records the first answer-text chunk. At width 16, median first-request-to-first-chunk time was 0.11–0.20 ms across variants. Median cold negotiation at the used peer, from `server/discover` receipt to first `tools/list` receipt, was 2.01–3.02 ms. First list receipt to last list response preparation was 1.21–1.51 ms. That loopback peer time accounts for only a small share of the hundreds of milliseconds in the native path. Cold Code Mode includes the deferred worker launch, discovery and result handoff, and `sources()` also pays the worker lifecycle with zero MCP requests. In the parallel workload the peer held all four calls concurrently in every trial. Its 25 ms minimum service delay could overlap, so four calls did not require 100 ms of serialized peer service.

Aggregate process CPU and wire marks provide stage bounds. The profile did not resolve a CPU hotspot because Linux `perf_event_paranoid=4` blocked `perf stat -e task-clock -- true`. Config I/O, capacity wait, VM compilation, serialization and internal settlement CPU are unpartitioned. The final chunk-to-`attempt_settled` time is an observed interval across multiple stages. The controlled provider, dev profile, loopback transport and shared-host tails make these numbers specific to the fixture.

## Discovery, schema and work equivalence

The used source (`fixture`) and unused source (`spare`) were both allowed in the configured exposure. One full remote discovery of the used source required one `initialize` and two or eight `tools/list` pages at widths 16 and 64, respectively. One full discovery of the spare required one `initialize` and one list page. The observed sequences also included one `server/discover` negotiation and one `notifications/initialized` for each initialized source.

| Phase | Base Direct discovery | Integrated Direct discovery | Integrated Code Mode discovery |
| --- | --- | --- | --- |
| Cold small and process restart | Both sources | Both sources | Used source after first model request |
| Warm small, serial and parallel | Both sources | Used source | Used source after first model request |
| Same-Conversation reload | Used source | Used source | Used source after first model request |
| Cold unused and `sources()` | — | — | Zero peer traffic |
| Cold `api()` | — | — | Used source after first model request, zero business calls |

Tool schema hashes were stable across every request in each configured variant and width. The base and integrated Direct schema hashes matched exactly within each width. The integrated Code Mode hash matched across widths. Three MCP resource helpers and `code_mode` comprised its four definitions. `sources()` returned two unbound descriptions with 12 UTF-8 bytes of description text and 133 bytes for the compact decoded directory result. `api()` returned 232 decoded JSON bytes for the real `fixture/lookup` declaration and its `key` schema.

| Model schema per request | Exposed tools | Compact JSON bytes | Estimated tokens |
| --- | ---: | ---: | ---: |
| Direct at width 16, either build | 17 | 15,590 | 3,898 |
| Direct at width 64, either build | 65 | 59,606 | 14,902 |
| Code Mode, either width | 4 | 4,252 | 1,063 |

| Task | Business calls | Direct outer calls / model requests | Code Mode outer calls / model requests | MCP structured result bytes | Provider-visible result bytes, Direct / Code Mode | Estimated result tokens, Direct / Code Mode | Verified answer |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Small | 1 | 1 / 2 | 1 / 2 | 24 | 32 / 17 | 8 / 5 | `31` |
| Serial | 3 | 3 / 4 | 1 / 2 | 94 | 122 / 17 | 31 / 5 | `73` |
| Parallel | 4 | 4 / 2 | 1 / 2 | 51,276 | 54,908 / 28 | 13,727 / 7 | `[84,85,86,87]` |

Result costs in the table count the tool content in the final model request. The serial Direct workload carried 250 result-content bytes across all requests, including earlier results replayed in subsequent requests. The cold `sources()` and `api()` calls carried 177 and 288 result-content bytes, respectively, in their next model requests. Token estimates apply `ceil(bytes / 4)` to the compact provider-wire JSON of each measured aggregate. Actual provider usage and the corresponding native whole-request token estimate are unavailable with this fixture.

All 210 native Attempts settled as completed and matched the acknowledged Attempt IDs. The reload and restart retained the same Conversation with new runtime incarnations. The peer verified source, tool and argument key on every business call. Both versions received the same eight per-key structured payload hashes. The provider decoded full Direct payloads, including the tail of each large response, and checked the Code Mode selected output. The serial sequence took its second and third keys from the previous replies. Each parallel result used a matching record from the tail of its corresponding input. No comparison trial failed, retried a business call or had a fixture error.

## Worker, catalog and footprint

The separate process trace found zero worker execs in either Direct trial and in the Code Mode unused turn. Each of the other eight Code Mode Attempts execed one worker, and all eight workers exited successfully and were reaped. From the fixture tool-call chunk to the worker `execve` entry, the observed median was 110.35 ms, with a range of 82.09–156.59 ms. This includes dispatch, scheduling and supervisor startup. Worker `execve` entry to `exit_group` entry was 74.47 ms at the median [8.93–139.77], and exit to the observed reap was 10.10 ms [1.39–20.26]. Peak RSS sampled via `/proc` ranged from 3,624 to 5,072 KiB across the workers. The 5 ms sampler can miss the lifetime maximum. These traced intervals have instrumentation overhead and are outside the timing comparison. [Process diagnostic](process-profile.json.gz), [system call traces](process-traces.tar.gz).

At width 16, median App Server high-water RSS just before shutdown of the first process was 223.7 MiB for base Direct, 235.7 MiB for integrated Direct and 230.3 MiB for integrated Code Mode. Each variant had one App Server and four observed descendant process entries in its ready and pre-shutdown trees, including the local Execution Client and its supervision. The Code Mode workers were transient. The dev executables totaled 641,797,016 B at base and 649,987,784 B at integrated, with 4,294,320 B for the new worker and 3,764,752 B added to `rustx` itself. Packaged, stripped and compressed release sizes remain unmeasured.

The catalog diagnostic requested `tools/catalog` without a resident Session. Source enumeration emitted zero MCP requests. While `spare` was held at a deterministic peer list barrier, the server completed a cold read of `fixture`, then an identical warm read and its cursor continuation. The two returned display pages contained 49 and 15 tools, totaling 341,965 compact JSON bytes. The warm read and continuation added zero peer initializes and zero list requests to the one initialize and eight list requests from the cold read. `spare` completed after release. Server diagnostics showed zero resident Sessions before and after. This checks the native endpoint consumed by the UI and independence from one blocked source. Browser rendering, a saturated preparation pool and machine/Context creation counters were outside this probe. [Catalog diagnostic](catalog-probe.json).

The lockfile adds local `rustx-code-mode-protocol` and `rustx-code-mode-worker`, registry packages `rquickjs`, `rquickjs-core` and `rquickjs-sys` at 0.15.0, and `relative-path` at 2.0.4. The diff deletes the 810-line `src/local_runtime/mcp_drafts.rs` and 338-line `src/tools/mcp/declaration_cache.rs`, removes `mcp/draftPrepare` and `mcp/draftCancel`, and replaces `workflow/toolCatalog` with `tools/catalog`. These are file deletion counts, including inline tests.

## Instrumentation limits and verification

| §14 item | Evidence and remaining limit |
| --- | --- |
| Cache, retention and active workset | Repeated qualified reads reuse the observed snapshot with zero remote work. Exact Store hit and retained-byte counters, plus live scope-held catalog bytes, are unavailable in the diagnostics used. Display page bytes describe RPC payloads. |
| Machine/Context and capacity | Remote initialization counts and native Session residency were observed. Machine and Context initialization counts, admission wait time and cache behavior under full preparation-pool saturation were unmeasured. |
| Worker heap and pending IPC | The configured per-worker heap cap is 64 MiB. The Store retention budget is 16 MiB. The Code Mode bridge budget is 8 MiB with 64 pending requests and four pending tool calls. These are independent configured limits. Actual VM heap use and pending IPC bytes/request high-water marks were unavailable. |
| Authorization and fault ownership | Every measured call was authorized by the fixture policy and resolved to the expected physical source, tool and arguments. The targeted `cargo +1.100.0 test --locked --all-features -p rustx-code-mode-worker --test ipc` run passed all 11 tests, including VM cancellation and timeout, malformed frames, pending work, stdout backpressure and bridge admission bounds. An end-to-end App Server failure, cancellation and crash matrix with live remote owners was outside these successful-turn captures and remains unverified here. |

The v88/v89 smoke check passed all 21 phases. Both timed captures passed with zero failed trials. The catalog probe and process diagnostic passed. The benchmark work changed only files under `benchmarks/mcp/`.
