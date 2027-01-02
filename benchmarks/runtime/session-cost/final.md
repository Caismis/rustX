# Multi-session results and recovery checks

A single browser kept all 50 tabs through both reconnects. The original
browser kept one after each reconnect. Clicking a quiet conversation,
reading its history and restoring the saved tabs now use **zero execution
attachments**. A user who opens a control that needs a runtime gets
one active attachment. After 32 turns a reader could still use the
unchanged question page. Two pending questionnaires needed one value
read each.

The [long-history comparison](history-reads.md) measures a different
case. With 100,000 messages on a fifth branch, a cold open took 0.46 seconds
at the median, down from 30.27 seconds. All 32 ordinary cold opens were
interactive within one second. The slowest took 500.038 ms. Four of
eight crash recoveries took over a second. Before compaction the combined
cost of opening and reaching the model on first send rose by 153 ms.

Fewer attachments help a person switching tabs. Subscribing to 50
active conversations still has a substantial cost. At width 50 the
ordinary server delivered 25.1 turns per second, down from 26.5.
The [notification traffic](#transport-totals) more than tripled in
bytes even as the number of frames fell. A [long wait at width five](#50-active-executions-on-two-connections)
also reduced throughput. The [failure checks](#failure-and-recovery-checks)
cover correctness under interruptions and changes in authority.

The [original build](https://github.com/Caismis/rustX/commit/7d35c999eb1da94c9ab6012c8823935a769867e4)
includes #765. See the [baseline report](baseline.md) for the first
failing methods and the original samples. We ran the same workloads on
the [integrated server](https://github.com/Caismis/rustX/commit/000b10a0adbb296b428e45609b8646a067f44ec3).
The [run instructions](README.md) give the build flags, inputs, warm-up
and counter definitions. The [long history experiment](history-reads.md)
uses a later reference revision to isolate the effects of changing the
read path.

Each comparison gives the original value first.
Percentiles use nearest rank. In a short series the p95 can be the
largest observation. The Chrome driver works through a real sidebar
on one connection. The server driver uses two authorized connections
for 50 active executions. The terminal driver exercises the TUI client
without painting a terminal. A simulated Web client supplies separate
evidence about questionnaire reads.

The Chrome run also includes a [title fix](https://github.com/Caismis/rustX/commit/aae2f15a07360e42ccc870fb42d97aa323a831be)
for a saved tab outside the first catalog page. Only the Web client and
its title test changed. We reused the measured native executable. The
simulated socket and terminal measurements used the earlier revision.

The production code under test uses App Server protocol 108 and native
protocol 101. We used the same host, SQLite settings and development
profile as the baseline. We ran with one Cargo build job and disabled debug information.
We started the drivers on CPUs 0 through 7. The capacity driver then
pins itself and its children to CPUs 2 and 8. The ordinary
binary had SHA-256 `3f9c7435aefabd84aca955f1e4dadcb9af930e973d39354c89d6ddb2ac2e8bec`. The opt-in build had SHA-256 `4349548b7e1b62d3939ba59a35aa238e33e9092f6fd8398a68f612c6431cfcbc`.

The redacted records include the [Chrome visits](final/web.jsonl),
[server](final/active.jsonl), [held read](final/hold.jsonl),
[terminal](final/terminal.jsonl) and [simulated client](final/simulated.jsonl).
We kept separate records for [50 sessions](final/profile50.jsonl) and
[one held page](final/hold-profile.jsonl) on the diagnostic binary.

## Changes and supporting evidence

| Work | Owner and result |
| --- | --- |
| [#774](https://github.com/Caismis/rustX/issues/774) · [#779](https://github.com/Caismis/rustX/issues/779) | [Who owns each fact](ownership.md), [baseline failures](baseline.md), [commands](README.md), [validation that moved or disappeared](simplification.md) and [long-context writes](long-context.md) |
| [#766](https://github.com/Caismis/rustX/issues/766) · [#767](https://github.com/Caismis/rustX/issues/767) · [#768](https://github.com/Caismis/rustX/issues/768) | [Per-call authorization and tool schema sizes](permissions.md) |
| [#781](https://github.com/Caismis/rustX/issues/781) | [Per-session status and residency](status.md) |
| [#775](https://github.com/Caismis/rustX/issues/775) | [History, Tool references and deferred details](history.md) |
| [#776](https://github.com/Caismis/rustX/issues/776) | [Questionnaires and answers](interactions.md) |
| [#778](https://github.com/Caismis/rustX/issues/778) | [Durable acceptance and recovery](acceptance.md) |
| [#780](https://github.com/Caismis/rustX/issues/780) | [Tab and observer lifetimes](visibility.md) |
| [#777](https://github.com/Caismis/rustX/issues/777) | [Current views and slow readers](views.md) |
| [#770](https://github.com/Caismis/rustX/issues/770) | [Tool output copies and publication](../tool-output/README.md) |
| [#771](https://github.com/Caismis/rustX/issues/771) | [Model input, Skill and MCP preparation](../preparation/README.md) |
| [#772](https://github.com/Caismis/rustX/issues/772) | [Persistence, search and recall](../storage/README.md) and [opening and inspecting long conversations](history-reads.md) |

The comparisons in the linked reports use the revisions and workloads named
there. Results below compare the original multi-session baseline with the
integrated build. All timings come from this host.

## Failed reads and lost tabs

| Run | Operation | Result | Before | After |
| --- | ---: | ---: | ---: | ---: |
| Server, 50 executions | `thread/read` | `observation_unavailable` | 29 | 4 |
| Server, 32 turns | `conversation/checkpointPage` | `read_cut_expired` | 1 | 0 |
| Server, 32 turns | `thread/read` | `observation_unavailable` | 36 | 0 |
| Diagnostic, 50 executions | `thread/read` | `observation_unavailable` | 32 | 0 |
| Diagnostic, 32 turns | `conversation/checkpointPage` | `read_cut_expired` | 1 | 0 |
| Diagnostic, 32 turns | `thread/read` | `observation_unavailable` | 35 | 4 |
| Chrome | `Tab list` | `lost_tabs` | 3 | 0 |
| Chrome | `thread/read` | `observation_unavailable` | 6 | 0 |
| Chrome | `thread/resume` | `attachment_capacity` | 6 | 0 |

Each lost tab event records a mismatch in the saved tab count. One event can cover multiple tabs. Diagnostic runs use separate processes.

## Visiting 50 conversations in Chrome

Each pass selected 50 sidebar entries and checked the saved answer
and the editable composer. A reconnect included a new page and a fresh
selection. The last reconnect brought cumulative browser requests for
`thread/read` from 1,838 to zero and `thread/resume` from 102 to zero.
The original browser had sent 444,468 bytes and received 10,354,728
bytes. The new one had sent 85,341 and received 1,871,076. The second
pass median still rose from 148.1 to 163.2 ms. Reconnect time stayed
above 1.8 seconds. The new run had no lost tabs or RPC failures.

Each restore loaded only the selected history. Across one, five, 20
and 50 saved identities, the second idle second produced no requests.
The seed runtime was already resident from the setup write. An idle
view required no execution attachment. These short windows test
background demand after convergence. They do not measure a day of use.

The revised driver then opened the session tree on a different tab,
typed a draft and opened the tree on the seed tab. The first runtime
retired during the five-minute idle interval. The browser sent no
requests during that interval. One runtime remained with one attachment.
Opening the original tab and its tree again took 782 ms. The draft
reappeared on its own branch under a different runtime incarnation.
All 50 tabs remained saved. This last retirement check has no baseline.

| Point | Saved tabs | Attachments | Runtimes | JS heap in MiB |
| --- | ---: | ---: | ---: | ---: |
| First pass | 38 to 50 | 32 to 0 | 45 to 1 | 35.40 to 32.23 |
| First reconnect | 1 to 50 | 1 to 0 | 45 to 1 | 29.32 to 29.30 |
| Second pass | 16 to 50 | 16 to 0 | 50 to 1 | 34.15 to 32.47 |
| Second reconnect | 1 to 50 | 1 to 0 | 50 to 1 | 29.43 to 29.32 |
| Restore 1 | 1 to 1 | 1 to 0 | 50 to 1 | 26.66 to 25.75 |
| Restore 5 | 1 to 5 | 1 to 0 | 50 to 1 | 26.72 to 25.77 |
| Restore 20 | 3 to 20 | 1 to 0 | 50 to 1 | 26.73 to 25.78 |
| Restore 50 | 11 to 50 | 1 to 0 | 50 to 1 | 26.73 to 25.79 |

| Pass | Timed visits | Before p50 / p95 in ms | After p50 / p95 in ms | Reconnect ms |
| --- | ---: | ---: | ---: | ---: |
| 1 | 50 to 50 | 157.0 / 205.3 | 155.0 / 211.9 | 1,858.6 to 1,841.3 |
| 2 | 50 to 50 | 148.1 / 208.9 | 163.2 / 196.4 | 1,842.3 to 1,823.3 |

## 50 active executions on two connections

Width is the number of simultaneous roots. We held the first round at
the local provider and let the next two run without a barrier. First
output and settlement use p50 / p95 in milliseconds. They include local
provider time. The slow viewer has its own test outside
these rounds. The held round makes the resource sample reproducible. Its latency includes
the time we deliberately spent waiting.

To estimate marginal cost we held active work at zero and divided the
change from one to 50 attachments by 49. For active work we kept 50
subscriptions, subtracted the reading at the end of width 20 from the
reading with 50 first responses held and divided by 50. The latter
difference includes the history added since the first reading, starting
the turns and changes in allocator state. CPU is cumulative process time.
An open file descriptor can outlive a view. RSS can outlive both.

The provider accepted 281 requests. All 50 closed stores passed the
driver's integrity and message checks. During the waits for idle status,
four calls to `thread/read` returned `observation_unavailable`, two during
seeding and two in the 50-root phase. The [driver](../app-server-capacity.py)
records that response and keeps checking for up to 30 seconds. It observed
every settlement and idle state. That transient response still exists.
No history or Trace read returned an expiry.

Two timing details matter.

- A view can show a settled attempt before it includes the committed
  assistant message. The first output clock stops on visible content
  in the protocol, even when the settlement clock has already stopped.
- At width five the ordinary run completed just 6.1 turns per second.
  The [throughput clock](../session_cost.py) spans two rounds. The
  [round timings](final/gaps.jsonl) start at the first turn in the
  first ungated round. All five settled by 217 ms. Waiting for idle
  and observing output took the slowest task to 1,430 ms. The next
  five began at 1,432 ms and all settled by 1,640 ms. Eight of ten
  `thread/read` responses took over a second, with the longest taking
  3.11 seconds. The final wait for idle falls outside the throughput
  clock. The separately instrumented run showed no such delay at this
  width. We retained the ordinary sample. These timings identify where
  the wait occurred without establishing its cause.

To reproduce the round timings, use `active-5.json` in the local server
output. Select the two rows with `held` false. Subtract the first round's
minimum `began_monotonic_ns` from each round's maximum `settled_monotonic_ns`,
the second round's minimum start and the first round's maximum
`began_monotonic_ns + 1000 * idle_us`. Divide the differences by one
million. The other widths use the same calculation.

### Ungated turns

| Width | Turns | First output before | First output after | Settled before | Settled after | Turns/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 2 | 62.6 / 70.6 | 72.7 / 73.3 | 62.6 / 70.6 | 72.7 / 73.3 | 14.2 to 13.5 |
| 5 | 10 | 179.6 / 191.1 | 184.9 / 214.0 | 179.6 / 191.2 | 181.4 / 214.0 | 25.1 to 6.1 |
| 20 | 40 | 590.7 / 742.7 | 708.8 / 758.3 | 590.8 / 742.7 | 649.1 / 758.3 | 26.8 to 25.9 |
| 50 | 100 | 1,148.7 / 1,842.8 | 1,174.8 / 1,937.8 | 1,148.8 / 1,842.9 | 1,127.6 / 1,897.0 | 26.5 to 25.1 |

### First responses held at the provider

| Width | Turns | First output before | First output after | Settled before | Settled after | Turns/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 89.7 / 89.7 | 129.4 / 129.4 | 89.8 / 89.8 | 129.4 / 129.4 | 11.1 to 7.7 |
| 5 | 5 | 203.8 / 205.6 | 5,576.3 / 5,592.3 | 203.9 / 205.7 | 5,540.3 / 5,555.2 | 24.1 to 0.9 |
| 20 | 20 | 677.1 / 716.4 | 9,348.8 / 9,369.0 | 677.2 / 716.6 | 9,266.8 / 9,299.8 | 27.3 to 2.1 |
| 50 | 50 | 1,715.4 / 1,931.1 | 1,962.2 / 2,031.6 | 1,715.5 / 1,931.3 | 1,755.0 / 1,888.6 | 25.7 to 26.2 |

### Server resources

| Sample | RSS MiB | CPU ms | Threads | FDs | SQLite FDs |
| --- | ---: | ---: | ---: | ---: | ---: |
| `empty_server` | 154.5 to 133.1 | 130 to 100 | 12 to 11 | 32 to 32 | 0 to 0 |
| `empty_attached_1` | 220.4 to 201.0 | 2,370 to 2,510 | 15 to 15 | 43 to 43 | 3 to 3 |
| `empty_attached_50` | 344.7 to 286.6 | 5,880 to 5,430 | 107 to 64 | 337 to 337 | 102 to 102 |
| `active_finished_20` | 497.5 to 404.2 | 21,190 to 22,980 | 108 to 90 | 339 to 388 | 104 to 151 |
| `active_held_50` | 510.5 to 420.9 | 23,880 to 25,600 | 107 to 90 | 390 to 442 | 104 to 151 |
| `active_finished_50` | 530.9 to 451.4 | 32,200 to 34,420 | 108 to 103 | 340 to 388 | 104 to 151 |
| `all_unloaded` | 533.1 to 443.5 | 35,000 to 37,020 | 57 to 53 | 35 to 40 | 1 to 4 |
| `reload_unload_cycle_2` | 542.8 to 461.9 | 37,160 to 38,860 | 57 to 53 | 35 to 40 | 1 to 4 |

| Change per unit | RSS KiB | CPU ms | Threads | FDs | SQLite FDs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Extra attachment | 2,596.98 to 1,790.20 | 71.63 to 59.59 | 1.88 to 1.00 | 6.00 to 6.00 | 2.02 to 2.02 |
| Held execution | 267.44 to 340.32 | 53.80 to 52.40 | -0.02 to 0.00 | 1.02 to 1.08 | 0.00 to 0.00 |

## Read latency

The driver attaches to each of 50 sessions with one seeded turn. It
reads each latest page and then repeats the reads on the same process.
The clock ends when the RPC returns. An initial read can benefit from
earlier work on that session. The [100,000-message experiment](history-reads.md)
covers starting with a cold process and the browser's first usable view.

In the revised driver all 50 initial resumes had a corresponding idle
notification for that conversation and incarnation. Its p50 / p95 from
the start of the call was 62.6 / 89.8 ms. All 24 reloads matched at
64.4 / 76.1 ms. The baseline did not collect this additional clock.

For 50 initial attachments the resume p95 fell from 96.7 to 78.0 ms.
The first history p95 rose from 14.1 to 17.1 ms and the first Trace
list p95 rose from 14.4 to 21.3 ms. The first block page and repeated
Trace detail were faster at both percentiles.

| Method | Pass | Samples | Before p50 / p95 in ms | After p50 / p95 in ms |
| --- | ---: | ---: | ---: | ---: |
| `thread/resume` | initial attach | 50 to 50 | 70.9 / 96.7 | 59.6 / 78.0 |
| `session/history` | initial reads | 50 to 50 | 10.4 / 14.1 | 10.2 / 17.1 |
| `session/historyPage` | initial reads | 50 to 50 | 11.4 / 14.1 | 6.9 / 10.7 |
| `session/traceHistory` | initial reads | 50 to 50 | 11.3 / 14.4 | 11.5 / 21.3 |
| `session/traceHistoryDetail` | initial reads | 50 to 50 | 8.2 / 10.8 | 6.0 / 10.5 |
| `session/history` | repeat reads | 50 to 50 | 10.2 / 11.3 | 10.3 / 11.7 |
| `session/historyPage` | repeat reads | 50 to 50 | 11.3 / 12.8 | 7.0 / 8.1 |
| `session/traceHistory` | repeat reads | 50 to 50 | 11.1 / 12.2 | 11.6 / 12.4 |
| `session/traceHistoryDetail` | repeat reads | 50 to 50 | 8.0 / 10.1 | 6.1 / 7.1 |
| `thread/resume` | active finished 50 | 24 to 24 | 1.5 / 2.8 | 1.8 / 8.2 |
| `thread/resume` | history browsed | 1 to 1 | 5.0 / 5.0 | 2.7 / 2.7 |
| `thread/resume` | reload | 24 to 24 | 71.9 / 76.4 | 61.6 / 70.3 |

## Paging with 32 completed turns

The empty pending set kept the same generation across 32 turns.
The view advanced from 0 to 406. Both the original cut and the fresh
one returned the empty list on their first try. We also interrupted a
message read at byte 7 and a request read at byte 31 on the first turn.
The [current driver](../app-server-capacity.py) resumed the same
locators, checked eight fields and recovered the original page, 36
message bytes and 13,484 request bytes. These last checks were added
after the baseline.

| Method | Pass | Samples | Before p50 / p95 in ms | After p50 / p95 in ms |
| --- | ---: | ---: | ---: | ---: |
| `session/history` | initial reads | 1 to 1 | 9.2 / 9.2 | 8.7 / 8.7 |
| `session/history` | initial older | 1 to 1 | 8.7 / 8.7 | 8.1 / 8.1 |
| `session/historyPage` | initial reads | 1 to 1 | 7.4 / 7.4 | 1.9 / 1.9 |
| `session/traceHistory` | initial reads | 1 to 1 | 15.8 / 15.8 | 14.4 / 14.4 |
| `session/traceHistoryDetail` | initial reads | 1 to 1 | 18.9 / 18.9 | 16.4 / 16.4 |
| `session/history` | repeat reads | 2 to 2 | 8.8 / 9.1 | 7.8 / 8.4 |
| `session/history` | repeat older | 2 to 2 | 9.0 / 11.5 | 7.7 / 7.9 |
| `session/historyPage` | repeat reads | 2 to 2 | 7.4 / 8.0 | 1.8 / 1.8 |
| `session/traceHistory` | repeat reads | 2 to 2 | 16.7 / 17.8 | 14.6 / 14.8 |
| `session/traceHistoryDetail` | repeat reads | 2 to 2 | 5.6 / 6.2 | 2.6 / 2.7 |

| Empty pending set | Before | After |
| --- | ---: | ---: |
| Cut before the 32 turns | read_cut_expired (1,153 µs) | returned (1,224 µs) |
| Fresh cut | returned (1,217 µs) | returned (1,402 µs) |

## Terminal driver

Each row measures 20 sequential turns in the terminal client. The
host cases add a second provider request per turn. With one viewer
paused we still require completion on the healthy connection. CPU and
RSS refer to the process measured by the [terminal driver](../../app-server/measure.mts).

The run without a host tool slowed from 46.9 to 75.7 ms at the
median. All four host medians fell. Twenty turns in each mode
give limited evidence about tails.

| Setting | Turns | Before p50 / p95 in ms | After p50 / p95 in ms | CPU ms | RSS after in MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| `no-host-tools` | 20 | 46.9 / 56.5 | 75.7 / 78.3 | 1,780 to 1,580 | 234.9 to 218.5 |
| `host-one-client` | 20 | 374.6 / 405.6 | 342.2 / 393.2 | 5,950 to 5,120 | 250.5 to 231.7 |
| `host-three-clients` | 20 | 377.6 / 403.0 | 341.7 / 398.1 | 6,710 to 6,200 | 256.7 to 235.2 |
| `host-three-clients-one-paused` | 20 | 370.5 / 412.2 | 342.2 / 399.0 | 6,650 to 6,030 | 257.7 to 235.6 |
| `host-three-resident-sessions` | 20 | 368.0 / 384.5 | 341.3 / 388.9 | 7,890 to 7,090 | 270.8 to 246.8 |

## Diagnostic build

These process totals come from another run with the profiling feature.
A wakeup can be coalesced before a capture. A directory scan can inspect
many routes. The [status isolation experiment](status.md) changes only one
session to distinguish that work from a barrier with 50 changing sessions.
The old replay counters and the current view counters describe different
objects. We compare the operations they have in common.

A dash means the old counter has no corresponding field in the
revised sample. After the first 50 attachments, status wakeups fell
from 2,491 to 50. Route entries visited still rose from 5,434 to 5,587
at that point. The two counters describe different work.

One read-only store stayed open after unloading all runtimes. In both
revised diagnostic runs the remaining App Server connection had one
open store and four SQLite file descriptors after unload and after
each of three reload and unload cycles. The baseline had zero open
stores and one SQLite descriptor at the same points. This matches the
[one Trace handle per connection](../../../src/app_server/connection.rs)
and [its lifetime](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/schema.rs).
We counted zero active roots, residents and attachments at all four
points. This experiment leaves one connection open. It does not measure
a process after the last viewer has disconnected.

| Counter | Empty | Subscribed | Read | 50 done | After third reload and unload |
| --- | ---: | ---: | ---: | ---: | ---: |
| Directory wakeups | 99 to — | 99 to — | 99 to — | 99 to — | 249 to — |
| Status wakeups | 2,491 to 50 | 2,524 to 50 | 2,696 to 200 | 3,465 to 884 | 3,935 to 987 |
| Capture jobs | 2,558 to 117 | 2,591 to 117 | 2,784 to 292 | 3,636 to 1,048 | 4,076 to 1,122 |
| Captures | 2,601 to 167 | 2,641 to 167 | 2,900 to 392 | 3,997 to 1,376 | 4,440 to 1,452 |
| Route entries | 5,434 to 5,587 | 12,059 to 12,237 | 57,834 to 51,212 | 166,334 to 118,262 | 172,720 to 124,401 |
| Encode attempts | 763 to 777 | 921 to 934 | 2,422 to 2,177 | 7,046 to 5,339 | 7,980 to 6,248 |
| Peak occupied slots | 2 to 2 | 2 to 2 | 2 to 2 | 2 to 2 | 2 to 2 |

| Counter | Empty | Subscribed | Read | 50 done | After third reload and unload |
| --- | ---: | ---: | ---: | ---: | ---: |
| Open attempts | 300 to 300 | 300 to 300 | 1,257 to 1,154 | 3,448 to 2,652 | 4,054 to 3,359 |
| Open now | 50 to 50 | 50 to 50 | 50 to 51 | 50 to 52 | 0 to 1 |
| Peak open | 51 to 51 | 51 to 51 | 52 to 53 | 52 to 53 | 52 to 53 |
| Writers started | 100 to 100 | 100 to 100 | 100 to 100 | 100 to 100 | 124 to 124 |
| Peak writes | 1 to 1 | 1 to 1 | 8 to 8 | 20 to 20 | 20 to 20 |
| Statements | 27,450 to 23,100 | 27,550 to 23,100 | 103,570 to 80,697 | 273,861 to 218,616 | 322,552 to 259,162 |
| Busy callbacks | 0 to 0 | 0 to 0 | 0 to 0 | 0 to 0 | 0 to 0 |

## Transport totals

The server driver counts requests and responses separately from
notifications. Bytes refer to JSON payloads. The [current view experiment](views.md)
isolates the cost of sending a bounded view when a subscriber missed a
previous update. A reduction in the number of updates can still increase
the number of bytes sent.

With 50 sessions the driver counted 26% fewer notifications and
3.56 times as many notification bytes. Request and response savings did
not cover that increase. An efficient browser with one visible window
should not be used to estimate the network cost of subscribing to 50
active conversations.

| Run | RPCs | Sent B | Received B | Notifications | Notification B | Peak in flight |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 50 sessions | 1,593 to 1,568 | 340,007 to 338,267 | 7,727,097 to 5,481,914 | 6,268 to 4,630 | 10,912,672 to 38,795,915 | 8 to 8 |
| Held page | 234 to 237 | 39,376 to 63,527 | 496,512 to 577,290 | 553 to 226 | 1,137,392 to 2,092,633 | 1 to 1 |

## Simulated Web clients

Each mode used one, five, 20 and 50 tabs. With 50 tabs, the original
client refused 18 visits in each of the last two modes. The
[revised driver](../../../web-console/test/session-cost.test.ts)
requires every attach to succeed. It checks that all the views are
resumable and that hidden ones have no target, snapshot, history or
Trace. The server accepts the detach before losing its acknowledgement
in the last mode. Each reconnect left only the selected claim.

We use a simulated socket to count value reads without provider or
network latency. With two questions, the baseline still lacked one body
after eight successful reads. The revised client loaded both in two
reads. With three questions it needed three reads. In 50 independent
sessions the client visited two questions eight times each. All 800
visits together required 100 value reads and no collection pages.
The in-process p95 was 0.125 ms. A [separate native test](interactions.md)
covers the identity of the request that can accept an answer.

| At 50 tabs | Releases | Held | Reconnects |
| --- | ---: | ---: | ---: |
| idle | 39 to 49 | 11 to 1 | 11 to 1 |
| unread | 0 to 49 | 32 to 1 | 32 to 1 |
| lostClaim | 39 to 49 | 32 to 1 | 32 to 1 |

## Failure and recovery checks

| What changed during the check | Expected observation | Evidence |
| --- | --- | --- |
| The inbox changed while a reader held an older page | The committed message, block and Tool occurrence kept their original bytes. A changed inbox rejected the old generation. | [History](history.md) · [Held page](final/hold.jsonl) |
| Two questions needed deferred reads. The subscriber disconnected during the answer. | Each body loaded once in the small fixture. Only an outstanding native wait could accept an answer. An old callback could not answer its replacement. | [Questions and receipts](interactions.md) · [Client samples](final/simulated.jsonl) |
| A provider continued producing output while one reader stopped and another stayed healthy | The stalled reader caught up to the final view after 4,100 updates. A full notification queue on one conversation left cancellation and the other conversation usable. | [Views](views.md) · [Queue pressure](../../../tests/scripted/app_server/outbound_backpressure.rs) |
| A final update raced registration, replacement or a cancelled poll | The quiet reader reached the current checkpoint. Earlier text ranges, routes and child activations could not update the replacement. | [Attachment tests](../../../tests/scripted/app_server/protocol/attachment.rs) · [Client reads](../../../web-console/test/bounded-observation-native.test.ts) |
| The source of a multibyte Tool result changed before restart | Trajectory showed exactly the result text sent to the provider, including the truncation marker, before the overwrite, after restart and after editing the next turn. | [Trajectory](../../../web-console/test/e2e/trajectory-durable-reads.spec.ts) · [Version selection](../../../web-console/test/e2e/later-edit-trajectory.spec.ts) |
| A process died on either side of the start, dispatch and result boundaries | Two reopens preserved the committed intent and effect count. An uncertain write stayed unknown. Losing the display had no effect on an accepted command. | [Commit boundaries](acceptance.md) · [Process death](../../../tests/boundary/durable/process_death/conformance.rs) |
| A different checkpoint activated, a parent continued or a selection changed before a restart | Snapshot reads used the saved branch, frontier and explicit exceptions. A different scope or an incomplete history failed verification. | [Long conversations](long-context.md) · [History ownership](ownership.md) |
| The browser left an unread tab, lost a release acknowledgement or waited through retirement | One selected display remained. Background work stayed discoverable and the saved draft reopened on its own branch. | [Visibility](visibility.md) · [Chrome](final/web.jsonl) · [TUI focus](../../../tui/test/session-focus.test.ts) |
| A different session attached or unloaded | Only the affected session recaptured status. A missed status signal could still be repaired. | [Status tests](status.md) |
| A Skill directory appeared between discovery and registration of its parent | Initial and replacement registrations both followed the new directory recursively. Unsubscribe released the watches. | [Configuration watcher](../../../crates/execution-client/src/watch/config.rs) |
| An approval or Tool catalog changed | The runtime reviewed the prepared call at dispatch. Neither a parent script nor an old receipt granted authority. | [Permission coverage](permissions.md) · [Preparation](../preparation/README.md) |
| The server refused the final checkpoint while a child sent a file | The visible parent retried its read after capacity returned. A replacement view discarded the old timer. Neither action repeated the upload or its model call. | [Root checkpoint](../../../web-console/test/root-checkpoint.test.ts) · [Request admission](../../../src/app_server/admission.rs) |
| A user opened a 100,000-message conversation after a crash, inspected a request, edited a turn or forked | The interrupted request stayed incomplete. Each earlier branch retained its closing message. The model received the edited turn without the superseded exchange. | [Long history reads](history-reads.md) |

The table combines focused tests and independent workloads. Each link identifies
the fixture that performed the check. The Chrome run does not mix every fault
into one session.

### What failed during review

- A browser could still show an old checkpoint after a child completed.
  The browser and server counted three thread metadata calls in different
  request lanes. Five ordinary calls plus a status read could deny the
  last checkpoint. The [admission test](../../../src/app_server/admission.rs)
  holds those slots and verifies that the checkpoint fits while one more
  ordinary request fails. The [Web tests](../../../web-console/test/root-checkpoint.test.ts)
  inject capacity errors at checkpoint and subscription. A quiet view
  rejoins with backoff on its original attachment. An older registration
  cannot publish, and the retry sends no model work. A second fault in
  the cold settings read originally left the workspace empty. The first
  successful subscription now fills missing settings. Reconnecting an
  existing observer with settings keeps them.
- A missing Skill directory could reappear while its parent watch was
  being installed. A real directory replacement timed out before the
  fix. The [configuration watcher](../../../crates/execution-client/src/watch/config.rs)
  now checks the watched scope after registration and moves to a closer
  path when necessary. The deterministic test interleaves creation with
  registration. The native test checks real filesystem notifications.
- A background job list can require a new page after its cut expires.
  A direct output read already names the job. Only the [list](../../../web-console/src/client/job-observation.ts)
  retains bounded restart behavior. The [presentation test](../../../web-console/test/background-presentation.test.tsx)
  keeps earlier output visible after a failed read.
- The [child navigation test](../../../web-console/test/e2e/child-navigation.spec.ts)
  now scrolls the enabled mobile history control into view. Its visibility
  can trigger the page load during the scroll that precedes a click.
  The test verifies the older request, the earlier report in the viewport
  and the return to the last report.
- Clicking the same conversation while its first resume was on the wire
  revoked the attachment before its reply. The
  [navigation test](../../../web-console/test/navigation-ownership.test.ts)
  holds that reply and clicks again. Both opens use the same operation.
  [Chrome](../../../web-console/test/e2e/mcp-cold-navigation.spec.ts)
  also exercises this ordering while a tool server starts.
- The first page of a returning conversation could displace the paragraph
  being read. In [the two-conversation test](../../../web-console/test/e2e/session-switch-reading.spec.ts)
  a saved offset of 3,033 px became 7,273 px when an incomplete page
  replaced a longer window. The previous text now stays visible until
  the replacement window is ready. A changed branch discards that text.
  [The short switch test](../../../web-console/test/e2e/session-switch-short.spec.ts)
  also checks for blank frames and stale text. Neither test uses the
  100,000-message fixture.
- The first version of independent history hid the context meter after
  compaction. The [two browser cases](../../../web-console/test/e2e/compaction.spec.ts)
  reopen a real summary. [Edit and retry](../../../web-console/test/commands.test.tsx)
  also checks that a local page triggers the reading and an inherited page
  waits for the user to request statistics. Neither path activates a runtime.
- Model selection could race the first Send on an observed branch.
  The [model test](../../../web-console/test/conversation-residency.test.tsx)
  delays attachment and checks for exactly one send after confirmation
  and none after rejection. The [browser test](../../../web-console/test/e2e/model-refresh.spec.ts)
  removes the original model before the user switches and sends.
  In a failing trace, the button sent `turn/interrupt` for a settled
  attempt during a model refresh. We held the checkpoint and subscription
  separately to reproduce it. Refresh now keeps Send disabled through both
  replies. [Stop tests](../../../web-console/test/composer-cancellation.test.tsx)
  still cover live cancellation and a lost observation.
- A refused draft could appear on a different branch after reconnect.
  The [branch tests](../../../web-console/test/cold-session-navigation.test.tsx)
  also cover an unknown send result. Only the original branch shows its
  files. Returning to it never uploads them or sends the message again.
- Returning to a Session discarded open file tabs while the browser
  checked its identity. The [preview test](../../../web-console/test/e2e/preview-workspace.spec.ts)
  caught this across two Sessions. A collapsed tab can keep its place
  without access to file contents. A visible preview requires a fresh
  lease for the same Conversation and runtime incarnation. Hiding Home
  or collapsing a panel during admission could also leave the next Send
  without a usable attachment. The [file tests](../../../web-console/test/session-files.test.tsx)
  delay the selection reply and count one resume for the waiting Send.
  The [Settings test](../../../web-console/test/conversation-residency.test.tsx)
  checks zero resumes until Home is visible again.
- After a restart the sidebar could still show the previous connection. The
  [trajectory test](../../../web-console/test/e2e/trajectory-durable-reads.spec.ts)
  now waits for the new Session list and checks the selected Session
  before inspecting the original request.
  The [read measurements](history-reads.md) start observing before the
  click so a short-lived change cannot disappear between the click
  and the next probe.
- A capacity refusal arriving after the user had hidden a file preview
  blocked reads on the selected branch. The [late refusal test](../../../web-console/test/passive-history-capacity.test.tsx)
  holds the resume reply across that transition. It checks that the same
  Session can load Trace without dispatching another resume.
- A failed model selection could block the next Send even after a
  subscription confirmed the selected model and profile. A premature
  retry could also lose a newer error. The [client tests](../../../web-console/test/cold-model.test.ts)
  interleave selection, confirmation and refresh. The
  [authoritative configuration](../../../web-console/src/client/model-selection.ts)
  must confirm both fields before the client sends. Acknowledging the
  choice alone cannot trigger a send.
- A missing or damaged observation digest used to block native request
  retrieval. The [publication test](../../../tests/durable/publication.rs)
  damages the digest and still completes a response. The
  [Trace tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/input_tests.rs)
  also corrupt the event identity, change the anchor count and invalidate
  a cached read. Both readers reject an identity conflict. Only the
  observation requires a valid observation witness. The [WAL comparison](history-reads.md#cost-of-the-extra-primary-key-index)
  accounts for the extra page in the text budget.
- A child tool result can arrive after the second model request has
  been frozen. The [parent isolation test](../../../tests/boundary/subagent/conformance.rs)
  now forces that order. Two scripted answers exhausted the fixture
  on request three. The third request must receive the late result.
  The parent receives the final answer without the tool's identifiers,
  result or interim text.
- The first final Chrome run preserved 50 saved tabs on both passes.
  Restoring the original session outside the first catalog page then
  showed its identifier as the title. We excluded that incomplete run.
  The [title test](../../../web-console/test/document-title.test.tsx)
  reproduced the error. An observed session missing from the current
  page now uses the existing exact summary reader. It can recover the
  title without changing page membership or requesting execution.

## Retired paths

These counts cover tracked text files in `src`, `crates`, `protocol`,
`web-console/src` and `tui/src`, including inline tests and generated text.
For each spelling, run the command below with both revisions. Counts for
different spellings can include the same file.

```sh
git grep -IlwF -e 'session/event' 7d35c999 -- src crates protocol web-console/src tui/src | wc -l
```

| Name | Files before | Files after | Current owner |
| --- | ---: | ---: | --- |
| `ReplayWeight` | 2 | 0 | [Current projection](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/projection.rs) |
| `ProjectionDelta`, `CheckpointDelta`, `base_cursor` | 7, 5, 6 | 0, 0, 0 | [Bounded views](views.md) |
| `EventDelivery`, `EventSubscription` | 19, 12 | 0, 0 | [View subscription](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/host/subscription.rs) |
| `session/event`, `session/view` | 8, 0 | 0, 10 | [Wire protocol](../../../docs/app-server-protocol.md) |
| `RecentInactiveViews`, `recentViewSnapshot` | 2, 2 | 0, 0 | [Selected display](visibility.md) |
| `interactionDetail` | 3 | 0 | [Per-request bodies](../../../protocol/app-server/interaction.ts) |
| `refresh_residency`, `start_status_observer` | 1, 2 | 0, 0 | [Local status wakeups](../../../src/local_runtime/session_runtime_manager/status.rs) |
| `readFreshCut` | 6 | 0 | [Job pages](../../../web-console/src/client/job-observation.ts) |

The old [MCP benchmark](../../mcp/base-7f44a687d.json) records 30 historical
`session/event` samples. It describes the old run. The active schemas,
fixtures and clients use the new protocol.

Some similarly named operations still have work to do.

- The [status observer](status.md) watches its own runtime and a local
  wakeup. The directory owns recovery after missed status changes.
- The [range reader](interactions.md) still assembles interaction bodies.
  It shares an in-flight read for a specific header and target. It drops
  that entry on retirement. Each body has an independent place in a
  bounded cache.
- `conversation/checkpointPage` still pages mutable collections. A changed
  generation or a replaced stream can invalidate a read. A display version
  alone cannot invalidate committed history or an unchanged question.
- For [configuration](../../../protocol/app-server/source-observation.ts)
  and Job pages, a changed generation can require starting the page over.
  Both allow at most two restarts. The live Job preview reads a fixed Job ID.
  A simulated expiry previously caused four requests over two ticks.
  The [test](../../../web-console/test/background-jobs.test.tsx) now requires
  exactly two and keeps the last output visible. A failed manual refresh
  leaves a stopped Job settled.

### Size of the change

Across `src`, `crates`, `web-console/src` and `tui/src`, Git counted
27,771 lines added and 27,886 removed from the original baseline to
`000b10a0a`. The later work since `48606b7dd` grew these directories
by 4,444 lines. Those counts include inline tests, test modules and
generated text. They exclude binaries and the separate Web test tree.
Reproduce them with `git diff --numstat 7d35c999 000b10a0a -- src crates web-console/src tui/src`
or substitute the later reference.

The [read path review](resume.md) explains the tradeoff. The later work
adds independent observation, direct reads of frozen ranges and checks
on their boundaries. It removes repeated initialization, several passes
over the same parent and an invalidation path for transcript totals.
Restoring the former model input still needs the original bytes and
their provenance. We kept the checks that establish both.

The subsequent off-page title repair added three lines and removed
one in the same source directories. Its test lives in the Web test tree.

## Local verification

The store suite passed 752 tests, with one wall-clock comparison
ignored by default. The execution crates passed 657 tests and
skipped five tests for Git LFS, mounts, Office, a subprocess fixture
and a large copy. The paired lifecycle run checked the models and proofs,
ran 143 native witnesses and passed 50 browser-client witnesses.
We saw the original title failure in Chrome and in the
[focused test](../../../web-console/test/document-title.test.tsx) before
the repair. The title, cold history and passive capacity suites passed
all 23 tests with the repair. The [workflow tests](../../../.github/scripts)
passed 80 tests.

One CI attempt stopped before the model step. The 1.8.0 download
had been replaced upstream. We compared the jar to the published
[release](https://github.com/tlaplus/tlaplus/releases/tag/v1.8.0),
its [asset metadata](https://api.github.com/repos/tlaplus/tlaplus/releases/assets/978605354)
and the [revision from the manifest](https://github.com/tlaplus/tlaplus/commit/76957193632dfd942458f266b907ed32d591e4fd).
The [workflow](../../../.github/workflows/ci.yml) downloads that asset by
ID and verifies its SHA-256 before use. The checksum test rejected a
truncated file. We reran `python3 -u test-support/verify_lifecycles.py --formal-only`
using the replacement. The full run above with the previous artifact
also exercised the integration witnesses.

From the repository root, set the build environment as in the
[reproduction instructions](README.md). Install the locked client dependencies
and sync the local HTTP fixture before the native run. We ran builds
serially. The long-history release profile has its own [instructions](history-reads.md#reproducing-a-pair).

```bash
export RUSTX_REQUIRE_PROVIDER_EMULATOR=1
export PYTHONPATH="$PWD/test-support/fake-provider/src"
export RUST_TEST_THREADS=2
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test -p rustx-durable --all-features --locked --lib -- --test-threads=1
cargo test --all-features --locked -p rustx-execution-protocol -p rustx-execution-server \
  -p rustx-execution-client -p rustx-execution-transport --lib --bins
python3 -Bu test-support/prepare_native_tests.py -- cargo test --all-targets --all-features --locked --no-run
cargo test --all-targets --all-features --locked --no-fail-fast
cargo test --doc --workspace --all-features --locked --no-fail-fast
bash test-support/prove_execution_mount_view.sh
for path in .github/scripts test-support benchmarks/runtime; do
  python3 -B -m unittest discover -s "$path" -p 'test_*.py'
done
node --test benchmarks/runtime/compare-http.test.mjs benchmarks/runtime/pi-oracle.test.mjs
pnpm --dir protocol/app-server typecheck
pnpm --dir web-console lint
pnpm --dir web-console typecheck
pnpm --dir tui typecheck
RUSTX_BINARY="$PWD/target/debug/rustx" pnpm --dir web-console test --maxWorkers=2
(cd tui && node --test --test-concurrency=1 'test/**/*.test.ts')
```

With `TLC_JAR` set to TLC and `LEAN_BIN` set to Lean 4.19.0, run
`python3 -u test-support/verify_lifecycles.py` without a model filter.
The [mapping to the read path](resume.md#what-the-models-cover) distinguishes
the checked transitions and proofs from the SQLite, RPC and browser
experiments. The [durability checks](../../../.agents/skills/verify-rustx-durable/SKILL.md)
also regenerate and compare the final-settlement chart.
