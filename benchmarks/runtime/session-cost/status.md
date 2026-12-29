# Status during session churn

The registry reports the Thread that changed. The old directory task, global
registry watch and per-resident subscriptions to that watch are gone. Each
observer samples its own native activity. It waits if the source is busy
and stops when its instance leaves the registry. The bounded directory
feed still lets Web and TUI discover changes in background Threads.

[Codex updates one Thread](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/src/thread_status.rs#L352).
[Pi Durable](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/session/session.ts#L898)
keeps commit observers out of storage admission.
[Roam](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/harness/runtime.ts#L151)
closes watches when their owner ends. The rustX lifecycle owner publishes
small status records in memory. It never waits for a viewer or performs a
database read during publication.

## Per-session evidence

The [status tests](../../../tests/scripted/app_server/protocol/status.rs)
start 1, 20 and 50 quiet residents. At each size they load one additional
Thread with two simultaneous callers, unload it and wait for its observer
to exit. Ten cycles at each size must leave every quiet resident's wake,
capture and exit counts unchanged. A separate test holds the old observer
across a same-ID replacement, checks the complete event order and forces
retirement failure on the new instance. The failed writer stays fenced.
Another test pauses an idle sample before publication and begins retirement.
Subscribers must see unloading followed by removal, with no intervening idle
event.

## Process evidence

The [records](status.jsonl) come from the [50-session diagnostic workload](README.md).
Both runs use the same driver and instrumented builds. To reproduce the first
run, apply the changes to `app-server-capacity.py` and `session_cost.py`
from #781 to the #779 baseline. Use each checkout's own protocol and request
expectations. Each run checks 281 provider requests and all 50 closed stores.

The driver times the first idle notification on the connection that issued
`thread/resume`, starting immediately before the request. It matches both
the Thread and incarnation even when the notification precedes the reply.
The initial measurement ends before the first turn starts. An idle event
from later work cannot fill a missing sample. These latencies include loading
the runtime. The status counters include direct reads and native changes.
Only the per-resident tests identify unrelated work.

### Work during churn

These counts are cumulative. Each cell shows the baseline and the revised
server. A job is a resident observer's blocking capture. A wake is a return
from its wait. Captures include direct callers. Routes count entries visited
by the transport.

| Phase | Wakes | Captures | Jobs | Routes | SQL statements |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 empty | 0 both | 51 both | 1 both | 3 → 4 | 8,005 → 7,961 |
| 20 empty | 424 → 19 | 503 → 94 | 453 → 44 | 874 → 868 | 16,860 both |
| 50 empty | 2,560 → 50 | 2,684 → 169 | 2,634 → 119 | 5,627 → 5,672 | 27,450 both |
| 50 active, settled | 3,501 → 901 | 4,056 → 1,440 | 3,678 → 1,078 | 165,902 → 164,197 | 272,665 → 272,119 |
| Unloaded | 3,623 → 960 | 4,136 → 1,454 | 3,751 → 1,088 | 171,318 → 169,488 | 300,562 → 299,923 |
| Three reload cycles | 3,873 → 1,005 | 4,407 → 1,521 | 4,022 → 1,155 | 172,292 → 170,527 | 321,403 → 320,764 |

The old directory observer woke 100 times during initial loading. The
revised server has no directory task. The table below covers the full run.
Writer admission counts simultaneous requests. The connection queue counts
reserved or occupied outbound slots. Neither count measures retained bytes.

| Resource | Before | After |
| --- | ---: | ---: |
| SQLite open attempts | 4,050 | 4,067 |
| Peak open connections | 52 | 52 |
| Open at finish | 0 | 0 |
| Writer threads started | 124 | 124 |
| Peak concurrent writer requests | 29 | 40 |
| SQLite busy callbacks | 0 | 0 |
| Peak slots on one connection | 2 | 2 |

### Time from resume to idle

| Requests | Before p50 / p95 (ms) | After p50 / p95 (ms) | Missing before / after |
| --- | ---: | ---: | ---: |
| 50 initial | 71.99 / 98.51 | 72.43 / 88.35 | 0 / 0 |
| 24 reloads | 72.22 / 80.55 | 74.22 / 123.95 | 0 / 0 |

These are single runs on one host. Scheduling, storage contention and the
intervening tool and approval changes can affect the timings. The isolated
churn tests establish which residents do work.

During active work, `thread/read` reported `observation_unavailable` 48 times
before and 36 times after the change. The driver records each failure. Both
runs delivered every tracked reply. The revised run had a higher reload p95
and more concurrent writer requests. It still enumerated 5,672 routes when
attaching the 50 empty Threads. The change removes unrelated status work.
It leaves transport enumeration, writer admission and display expiry to
#777, #772 and the final #779 comparison.
