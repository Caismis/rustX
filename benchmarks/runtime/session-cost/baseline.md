# Multi-session baseline

The server and clients use [7d35c999](https://github.com/Caismis/rustX/commit/7d35c999eb1da94c9ab6012c8823935a769867e4),
including #765. The ordinary binary has SHA-256
`346938a5195585a0ca9d260f91f54cc7dce1351d1e7c4163e9fb1e6892f93660`.
The [commands and sampling rules](README.md) use the dev profile with debug
information disabled. The diagnostic build adds the opt-in counters in this
change. Its timings do not enter the ordinary measurements.

The machine ran Linux 7.0.0-43-generic on an Intel Core i9-14900K with
131,513,068 KiB of RAM. The default file store used WAL, NORMAL synchronous
mode, 512-byte pages, a 2,000 KiB cache setting and a 7,825-page automatic
checkpoint. The server used App Server protocol 107 and native protocol 100.
Every run started with an empty runtime directory.

## First failures

The [held read](baseline/hold.jsonl) succeeded before seeding. After 32
completed turns the same `conversation/checkpointPage` request for
`pending_interactions` returned `read_cut_expired`. The attachment and
both collection generations were unchanged. The initial and current reads
returned the same empty list. The display revision advanced from 0 to 392.
The driver issued no retry. This reproduces the failure on a live empty
collection. It does not identify the original user's failing request.

The [simulated client](baseline/simulated.jsonl) completed a deferred form
in one value read. With two forms the first missing body alternated. Eight
successful reads left one form missing. In 50 visits the client retained
11 idle controllers. With unread completions or stale release claims it
retained 32, refused 18 visits and attempted 32 resumes on reconnect.
The simulated server reports `invalid_state` for admission at the limit.

## Browser visits

The [Chrome run](baseline/web.jsonl) selected 50 sessions twice, in the
same order. All 100 selections showed the stored answer. The driver failed
its final error check. Six `thread/resume` requests hit `attachment_capacity`
and six `thread/read` requests returned `observation_unavailable`. Seeing
the stored answer does not prove that the live session attached.

| Pass | Visits | Selection p50 / p95 in ms | Reconnect in ms |
| --- | ---: | ---: | ---: |
| First | 50 | 157.0 / 205.3 | 1,858.6 |
| Return | 50 | 148.1 / 208.9 | 1,842.3 |

The first pass ended with 38 saved views, 32 attachments and zero active
roots. From the first visit to the fiftieth the browser heap after garbage
collection grew by 9,109,192 bytes, or 182 KiB per additional visit. After
the return pass the browser had saved 16 views. The two passes and
reconnections sent 444,468 bytes and received 10,354,728 bytes. The browser
issued 1,838 `thread/read` requests, including 76 in the second immediately
after the fiftieth selection. This interval includes attachment work.

A separate restore probe supplied 1, 5, 20 and 50 saved tabs with one
selected session. Each used one detailed attachment on one Web connection.
Only 1, 1, 3 and 11 tabs respectively survived in the saved navigation.
The driver reports each loss. No requests arrived in the second idle second.
The baseline cannot estimate the cost of 50 retained tabs.

## Server cost

The [server run](baseline/active.jsonl) used 50 seeded sessions. The local
provider observed 281 requests. All 50 closed stores passed SQLite integrity
and message checks. The active barrier confirmed 50 simultaneous roots on
two controller connections. The driver saw 29 transient
`thread/read` observation failures while checking retirement. These checks
are separate from the history and trace reads.

| Width | Ungated turns | First output p50 / p95 in ms | Settled p95 in ms | Turns per second |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 2 | 62.6 / 70.6 | 70.6 | 14.2 |
| 5 | 10 | 179.6 / 191.1 | 191.2 | 25.1 |
| 20 | 40 | 590.7 / 742.7 | 742.7 | 26.8 |
| 50 | 100 | 1148.7 / 1842.8 | 1842.9 | 26.5 |

| Method | First pass p50 / p95 in ms | Second pass p50 / p95 in ms |
| --- | ---: | ---: |
| thread/resume | 70.9 / 96.7 | No second resume in this pass |
| session/history | 10.4 / 14.1 | 10.2 / 11.3 |
| session/historyPage | 11.4 / 14.1 | 11.3 / 12.8 |
| session/traceHistory | 11.3 / 14.4 | 11.1 / 12.2 |
| session/traceHistoryDetail | 8.2 / 10.8 | 8.0 / 10.1 |

Each pass took 50 samples per method. In the separate 32-turn run, opening
the latest page took 9.2 ms and paging back took 8.7 ms. Two more reads of
each yielded 8.8 / 9.1 ms for latest and 9.0 / 11.5 ms for older.

At zero active roots, moving from one
to 50 empty attachments added 127,252 KiB of RSS and 294 file descriptors.
That is 2,597 KiB and six descriptors per additional resident attachment.
The browser can keep a tab without paying that full cost.

At 50 subscriptions, moving from the end of the width-20 workload
to the 50-root barrier added 13,372 KiB, or 267 KiB per active execution.
This includes the start of each turn. The fixed order of the run also
changes the history depth and allocator state. After unload, zero loaded
runtimes and 35 open descriptors still coincided with 545,876 KiB of RSS.
The peak was 560,996 KiB. RSS alone cannot show a leak.

The [TUI client](baseline/terminal.jsonl) ran 20 sequential turns per mode.
With a host tool it recorded 374.6 / 405.6 ms p50 / p95 with one viewer and
377.6 / 403.0 ms with three. With the third viewer paused the healthy client
settled all 20 turns at 370.5 / 412.2 ms. Each host workload made 40 provider
requests. The no-host workload made 20.

## Status and storage

The [instrumented workload](baseline/profile50.jsonl) counted 2,491 resident
observer wakeups and 2,558 blocking status jobs while attaching 50 empty
sessions. No provider request had started. The directory had woken 99
times. Captures also include direct requests. These process totals do not
identify which individual sessions woke. The per-session test in #781 must
separate relevant activity from unrelated recapture.

At that point the store had attempted 300 opens and had 50 instrumented file
connections open. The writer had started 100 threads cumulatively. The
transport had enumerated 5,434 route entries. After all 50 subscriptions
the empty display rings held zero events but charged 39,321,600 bytes for
initial checkpoints. The charge is a budget reservation. It does not
measure allocated memory.

At the end of the 50-root workload the 50 display rings held 3,132 records
and at least 18,156,368 bytes of identified allocations. The SQLite statement
count reached 273,861 with zero busy callbacks. Up to 20 writer requests
overlapped across the process. Transport serialization ran 7,046 times.
The observed peak was two reserved or occupied outbound slots on one
connection. No file connection remained after unload.

The [held-read diagnostic](baseline/hold-profile.jsonl) delivered 372
events by the end of the read passes. It retained 262, charged at 16,698,301 bytes. It reproduced the
expiry. The [eviction loop](https://github.com/Caismis/rustX/blob/7d35c999eb1da94c9ab6012c8823935a769867e4/src/runtime_client/projection/publication.rs#L974)
discards the initial cut when it removes the first event. This run was
below the 4,096-event limit. The 16 MiB byte limit forced removal. The
[live read](https://github.com/Caismis/rustX/blob/7d35c999eb1da94c9ab6012c8823935a769867e4/src/runtime_client/host/checkpoint.rs#L11)
checks display retention before it consults the pending wait owner.
