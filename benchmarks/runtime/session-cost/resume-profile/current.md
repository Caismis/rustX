# Revised writer with 100,000 messages

The revised build wrote the requests. This pair tests the compact selection on disk.
This [single pair](current.jsonl) is separate from the [four pairs](README.md).
Times are in milliseconds. The counters cover work through settlement.
An arrow connects the two builds. An unchanged value appears once.

## Browser opening times

Visible requires two consecutive frames in which the displayed answer
passes a hit test. Editable requires an editable message field and a usable
Edit control. Interactive includes the subscription where one is needed.
Reopening to send, to edit or to page starts on a separate cold copy.
Every warm observation starts in a new browser context on the same server.

| Conversation | Process | Visible before | Visible after | Editable before | Editable after | Interactive before | Interactive after | Resume RPC before | Resume RPC after |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Before compaction | Cold | 214.2 | 275.0 | 516.1 | 358.6 | 516.1 | 358.6 | 95.7 | — |
| Before compaction | Warm | 217.2 | 271.6 | 472.3 | 303.1 | 472.4 | 303.2 | 75.8 | — |
| Before compaction | Fresh for send | 214.2 | 261.5 | 537.1 | 337.8 | 537.1 | 337.8 | 132.2 | — |
| After compaction | Cold | 231.2 | 300.1 | 1,427.6 | 326.4 | 1,427.6 | 326.5 | 546.1 | — |
| After compaction | Warm | 227.7 | 279.2 | 467.7 | 301.8 | 467.7 | 301.8 | 68.5 | — |
| After compaction | Fresh for send | 232.1 | 275.2 | 1,217.4 | 301.7 | 1,217.5 | 301.7 | 601.4 | — |
| After compaction | Fresh for edit | 232.2 | 292.6 | 1,239.7 | 363.3 | 1,239.7 | 363.3 | 568.4 | — |
| Fifth branch | Cold | 25,847.6 | 453.1 | 30,416.8 | 473.2 | 30,416.8 | 473.2 | 30,114.2 | — |
| Fifth branch | Warm | 263.5 | 444.8 | 288.1 | 463.3 | 288.1 | 463.3 | 13.1 | — |
| Fifth branch | Fresh for send | 26,076.7 | 433.4 | 30,561.6 | 454.0 | 30,561.7 | 454.0 | 30,001.9 | — |
| Fifth branch | Fresh for paging | 27,016.2 | 458.5 | 31,535.4 | 478.1 | 31,535.4 | 478.1 | 31,231.8 | — |
| Fifth branch | Warm for paging | 271.3 | 434.6 | 293.9 | 453.8 | 293.9 | 453.8 | 18.7 | — |
| After SIGKILL | Cold | 222.0 | 239.7 | 1,205.7 | 785.0 | 1,205.9 | 785.0 | 559.3 | 301.5 |
| After SIGKILL | Warm | 226.8 | 274.8 | 482.0 | 374.6 | 482.0 | 374.6 | 68.6 | — |
| After SIGKILL | Fresh for send | 238.0 | 233.0 | 1,232.1 | 789.3 | 1,232.2 | 789.4 | 596.8 | 336.0 |

## On-demand execution

The resume columns count and sum `thread/resume` calls during the action.
An edit from an idle window can require both a parent and a successor
attachment. Both clocks start at the click. The first stops when the fixture
receives the model request. The second stops when the reply is visible.
Fork opens a new session and makes no model request. The action totals
in the next section include its time to open.

| Action | Resumes during action | Resume time before | Resume time after | Provider reached before | Provider reached after | Visible reply before | Visible reply after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Send through visible reply, before compaction | 0 → 1 | — | 49.3 | 1,102.8 | 1,500.8 | 1,202.3 | 1,590.6 |
| Send through visible reply, after compaction | 0 → 1 | — | 200.8 | 6,361.7 | 1,257.7 | 6,541.3 | 1,420.7 |
| Send through visible reply, fifth branch | 0 → 1 | — | 1,993.5 | 7,090.9 | 5,379.1 | 8,735.8 | 5,464.3 |
| Send through visible reply, after SIGKILL | 0 → 0 | — | — | 6,350.0 | 687.7 | 6,498.8 | 849.3 |
| Create independent Fork | 1 → 2 | 27,254.2 | 2,616.5 | — | — | — | — |
| Edit and retry, original | 1 → 2 | 7,934.1 | 1,529.4 | 17,898.2 | 6,424.0 | 20,283.2 | 6,611.0 |
| Regenerate, original | 1 → 1 | 7,918.4 | 1,220.7 | 22,287.2 | 7,823.9 | 24,509.6 | 7,996.1 |
| Edit and retry, fifth branch | 1 → 2 | 8,005.1 | 3,147.6 | 20,666.0 | 8,051.3 | 22,773.0 | 8,241.1 |
| Regenerate, fifth branch | 1 → 1 | 7,949.0 | 1,228.7 | 22,408.8 | 8,027.0 | 24,620.1 | 8,211.5 |

## Measurements and work counts

The counters span one operation through settlement. RPCs can overlap.
The row for a visible request tab and the row for settled fields are two
clocks on the same read. Only the latter reports its counters. The
final column includes original messages resolved by individual lookups
as well as full reconstructions.

### Server startup

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ready before compaction | 27.7 | 27.1 | 0 | 0 | 0 |
| Ready after compaction | 32.5 | 39.5 | 0 | 0 | 0 |
| Ready with five branches | 41.8 | 43.0 | 0 | 0 | 0 |
| Ready after SIGKILL | 27.8 | 25.0 | 0 | 0 | 0 |

### Browser actions

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Open before compaction, cold | 516.1 | 358.6 | 0 | 0 | 0 |
| Open before compaction, warm | 472.4 | 303.2 | 0 | 0 | 0 |
| Open original, cold | 1,427.6 | 326.5 | 0 | 0 | 0 |
| Open original for editing, cold | 1,239.7 | 363.3 | 0 | 0 | 0 |
| Open original, warm | 467.7 | 301.8 | 0 | 0 | 0 |
| Open after SIGKILL, cold | 1,205.9 | 785.0 | 0 | 0 | 0 |
| Open after SIGKILL, warm | 482.0 | 374.6 | 0 | 0 | 0 |
| Open fifth branch, cold | 30,416.8 | 473.2 | 4 → 0 | 0 | 0 |
| Open fifth branch, warm | 288.1 | 463.3 | 0 | 0 | 0 |
| Open Trajectory | 83.7 | 115.0 | 0 | 0 | 0 |
| Show request tab | 48.1 | 92.3 | — | — | — |
| Request fields settle | 1,258.4 | 171.8 | 14 → 0 | 14 → 0 | 10708 → 31 |
| Show first input | 212.8 | 70.8 | 2 → 0 | 2 → 0 | 1530 → 2 |
| Show historical result | 180.7 | 108.2 | 1 → 0 | 1 → 0 | 761 → 0 |
| Create independent Fork | 121,318.2 | 17,054.6 | 4 → 0 | 0 | 0 |
| Edit and retry, original | 20,283.2 | 6,611.0 | 4 → 0 | 0 | 0 |
| Regenerate, original | 24,509.6 | 7,996.1 | 1 → 0 | 0 | 0 |
| Edit and retry, fifth branch | 22,773.0 | 8,241.1 | 0 | 0 | 0 |
| Regenerate, fifth branch | 24,620.1 | 8,211.5 | 1 → 0 | 0 | 0 |
| Reopen for first send, before compaction | 537.1 | 337.8 | 0 | 0 | 0 |
| Send through visible reply, before compaction | 1,202.3 | 1,590.6 | 0 | 0 | 0 |
| Reopen for first send, after compaction | 1,217.5 | 301.7 | 0 | 0 | 0 |
| Send through visible reply, after compaction | 6,541.3 | 1,420.7 | 0 | 0 | 0 |
| Reopen for first send, fifth branch | 30,561.7 | 454.0 | 4 → 0 | 0 | 0 |
| Send through visible reply, fifth branch | 8,735.8 | 5,464.3 | 0 | 0 | 0 |
| Reopen for first send, after SIGKILL | 1,232.2 | 789.4 | 0 | 0 | 0 |
| Send through visible reply, after SIGKILL | 6,498.8 | 849.3 | 0 | 0 | 0 |
| Open, fifth branch, cold | 31,535.4 | 478.1 | 4 → 0 | 0 | 0 |
| Read older messages, fifth branch, cold | 53,319.7 | 609.6 | 0 | 0 | 0 |
| Show trajectory, fifth branch, cold | 1,365.8 | 121.2 | 0 | 0 | 0 |
| Open, fifth branch, warm | 293.9 | 453.8 | 0 | 0 | 0 |
| Read older messages, fifth branch, warm | 49,549.5 | 580.7 | 0 | 0 | 0 |
| Show trajectory, fifth branch, warm | 1,373.6 | 112.6 | 0 | 0 | 0 |

### Interrupted input

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Inspect interrupted input | 286.7 | 42.2 | 3 → 0 | 3 → 0 | 2299 → 32 |

### Trace timeline

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read timeline | 14.4 | 11.9 | 0 | 0 | 0 |
| Repeat timeline | 9.8 | 14.4 | 0 | 0 | 0 |

### Request before compaction

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read request summary | failed 1/1 6,096.1 | 330.3 | 1 → 0 | 1 → 0 | 100002 → 32 |
| Repeat summary | failed 1/1 6,048.7 | 0.9 | 1 → 0 | 1 → 0 | 100002 → 0 |
| First 16 messages | failed 1/1 5,986.9 | 5.4 | 1 → 0 | 1 → 0 | 100002 → 0 |
| Last two messages | failed 1/1 6,031.8 | 4.0 | 1 → 0 | 1 → 0 | 100002 → 2 |
| One message, fresh reader | failed 1/1 6,025.1 | 339.2 | 1 → 0 | 1 → 0 | 100002 → 1 |
| One message from last page | failed 1/1 6,010.5 | 0.8 | 1 → 0 | 1 → 0 | 100002 → 0 |
| Text of that message | failed 1/1 6,034.9 | 0.7 | 1 → 0 | 1 → 0 | 100002 → 0 |
| 96 KB text in a single message | failed 1/1 6,004.3 | 7.4 | 1 → 0 | 1 → 0 | 100002 → 1 |
| Complete RPC detail | failed 1/1 6,061.0 | 7,019.4 | 1 | 1 | 100002 |
| Repeat complete detail | failed 1/1 6,016.8 | 4,821.8 | 1 → 0 | 1 → 0 | 100002 → 0 |

### Request after compaction

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read request summary | 161.2 | 23.0 | 2 → 0 | 2 → 0 | 1528 → 31 |
| Repeat summary | 160.4 | 1.5 | 2 → 0 | 2 → 0 | 1528 → 0 |
| First 16 messages | 86.4 | 21.6 | 1 → 0 | 1 → 0 | 765 → 0 |
| Last two messages | 81.4 | 8.2 | 1 → 0 | 1 → 0 | 765 → 2 |
| One message, fresh reader | 84.2 | 8.5 | 1 → 0 | 1 → 0 | 765 → 1 |
| One message from last page | 86.0 | 0.7 | 1 → 0 | 1 → 0 | 765 → 0 |
| Text of that message | 82.7 | 0.5 | 1 → 0 | 1 → 0 | 765 → 0 |
| Complete RPC detail | 4,856.2 | 75.5 | 62 → 1 | 62 → 1 | 47380 → 765 |
| Repeat complete detail | 4,844.3 | 41.6 | 62 → 0 | 62 → 0 | 47380 → 0 |

### Native tests in the development profile

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reconstruct model input | 8,488.9 | 6,549.3 | 2 → 1 | 1 | 100002 |
| Read complete frozen detail | failed 1/1 | 18,819.2 | 1 after | 1 after | 100002 after |

## Reading complete text and details

The split read is one long message. Full reads cover the complete request
and its outcome. A repeat uses the same store. Timing cells give the median of each
per-stream statistic over successful runs. The first part
can include preparing all remaining bytes. Later percentiles include
only subsequent calls.

| Request | Bytes | Parts | First part before (ms) | First part after (ms) | Later parts p50 before (ms) | After (ms) | Later parts p95 before (ms) | After (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pre split | 96885 | 2 | — | 6.2 | — | 1.2 | — | 1.2 |
| Pre full | 94419675 | 1441 | — | 2,156.2 | — | 3.2 | — | 4.6 |
| Pre full-warm | 94419675 | 1441 | — | 6.8 | — | 3.1 | — | 4.7 |
| Post full | 743493 | 12 | 547.7 | 38.2 | 390.4 | 3.3 | 399.4 | 3.7 |
| Post full-warm | 743493 | 12 | 547.6 | 5.4 | 390.5 | 3.2 | 393.3 | 3.8 |
