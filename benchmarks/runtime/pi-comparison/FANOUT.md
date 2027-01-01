# Concurrent session probe

Use Linux, Python 3.11+ with assertions enabled and websockets installed. Supply release binaries with their sibling helpers. From this directory run

```sh
python3 -m unittest test_fanout
python3 fanout.py "$BASE_108" "$CANDIDATE_109" --pairs 2 --cases 1/1 5/0 5/1 5/5 > smoke.jsonl
python3 fanout.py "$BASE_108" "$CANDIDATE_109" --pairs 30 --read-limit 4 > fanout.jsonl
```

Each case is sessions/detail subscriptions. The default cases are 1/1, 5/5, 20/20, 50/50, 50/0 and 50/1. Every initialized connection gets status for every session, so 50/1 already includes 49 status-only sessions. The 32-attachment cap requires two connections at 50. Both receive broadcasts and both count toward JSON bytes. Zero detail still observes status. Compare the same case across binaries.

Each JSON line identifies a fresh server, binary digest, pair and protocol. Record build flags and commits alongside the file. Pair order alternates AB and BA. Failure stops the run after printing its row. Each sample has a 180-second budget including serial setup. The server uses four Tokio workers. Two concurrent RPC admissions per connection limit pressure. The loopback provider holds its first replies until all sessions have requested a read. The primary run allows four outstanding read proposals per batch. Repeat with the default of eight to exercise the execution connection limit. A new read can overlap retirement of an earlier request, so retain busy responses as failed samples and report them separately. Each row records the selected limit. Each must return its own file marker before receiving an answer. The driver checks one inotify access event per file and one question/answer pair per history. Inotify can coalesce adjacent accesses. This counts observed accesses, not syscalls.

Timing starts before submitting the batch and ends after active-to-idle broadcasts on every connection and settled views for all detailed sessions. Visible latency starts before each admission queue and measures receipt of the first matching answer in a view. Status-only sessions have no visible latency. History verification follows timing. Notification bytes include all WebSocket JSON notifications received during that interval, excluding framing and late deliveries. A second counter includes any notifications through history verification. Provider sizes are body bytes. RPC sizes count turn admission only. CPU covers the server process alone. Peak RSS in KiB includes server setup. These samples measure first turns on attached sessions. The loopback barrier contributes to latency. Smoke runs establish feasibility only.
