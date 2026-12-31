# Control with 1,000 messages

The reference build wrote these requests. This is a size control.
This [single pair](control.jsonl) is separate from the [four pairs](README.md).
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
| Before compaction | Cold | 214.8 | 301.5 | 505.9 | 368.9 | 505.9 | 368.9 | 93.2 | — |
| Before compaction | Warm | 208.5 | 258.1 | 414.5 | 338.5 | 414.5 | 338.5 | 59.9 | — |
| Before compaction | Fresh for send | 218.9 | 263.8 | 561.3 | 337.0 | 561.3 | 337.1 | 103.3 | — |
| After compaction | Cold | 229.6 | 275.3 | 589.5 | 298.6 | 589.6 | 298.6 | 117.2 | — |
| After compaction | Warm | 189.3 | 270.3 | 415.1 | 293.0 | 415.1 | 293.0 | 81.6 | — |
| After compaction | Fresh for send | 232.3 | 280.3 | 590.3 | 303.0 | 590.3 | 303.0 | 106.8 | — |
| After compaction | Fresh for edit | 205.9 | 273.7 | 589.3 | 295.7 | 589.3 | 295.8 | 112.5 | — |
| Fifth branch | Cold | 728.2 | 283.7 | 907.7 | 300.0 | 907.7 | 300.1 | 534.6 | — |
| Fifth branch | Warm | 244.2 | 254.7 | 277.4 | 274.6 | 277.5 | 274.7 | 12.7 | — |
| Fifth branch | Fresh for send | 675.0 | 260.4 | 840.9 | 277.2 | 841.0 | 277.2 | 531.0 | — |
| Fifth branch | Fresh for paging | 641.8 | 250.3 | 829.9 | 269.2 | 829.9 | 269.2 | 499.8 | — |
| Fifth branch | Warm for paging | 294.3 | 247.6 | 319.3 | 272.2 | 319.4 | 272.3 | 12.9 | — |
| After SIGKILL | Cold | 222.4 | 278.8 | 548.1 | 643.5 | 548.3 | 643.5 | 113.9 | 107.8 |
| After SIGKILL | Warm | 228.0 | 328.2 | 482.6 | 408.1 | 482.7 | 408.1 | 53.6 | — |
| After SIGKILL | Fresh for send | 228.5 | 242.9 | 540.8 | 572.4 | 540.9 | 572.5 | 126.0 | 142.4 |

## On-demand execution

The resume columns count and sum `thread/resume` calls during the action.
An edit from an idle window can require both a parent and a successor
attachment. Both clocks start at the click. The first stops when the fixture
receives the model request. The second stops when the reply is visible.
Fork opens a new session and makes no model request. The action totals
in the next section include its time to open.

| Action | Resumes during action | Resume time before | Resume time after | Provider reached before | Provider reached after | Visible reply before | Visible reply after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Send through visible reply, before compaction | 0 → 1 | — | 40.4 | 65.1 | 431.2 | 241.7 | 619.3 |
| Send through visible reply, after compaction | 0 → 1 | — | 45.6 | 111.2 | 479.3 | 283.7 | 673.7 |
| Send through visible reply, fifth branch | 0 → 1 | — | 37.9 | 130.4 | 501.4 | 339.1 | 679.5 |
| Send through visible reply, after SIGKILL | 0 → 0 | — | — | 99.3 | 79.7 | 252.9 | 265.7 |
| Create independent Fork | 1 → 2 | 1,243.4 | 155.9 | — | — | — | — |
| Edit and retry, original | 1 → 2 | 79.6 | 132.0 | 539.0 | 737.9 | 634.2 | 956.3 |
| Regenerate, original | 1 → 1 | 76.9 | 44.1 | 518.0 | 490.9 | 599.0 | 574.2 |
| Edit and retry, fifth branch | 1 → 2 | 80.7 | 174.9 | 561.4 | 781.5 | 649.6 | 1,003.1 |
| Regenerate, fifth branch | 1 → 1 | 78.2 | 54.5 | 580.0 | 487.2 | 653.4 | 559.2 |

## Measurements and work counts

The counters span one operation through settlement. RPCs can overlap.
The row for a visible request tab and the row for settled fields are two
clocks on the same read. Only the latter reports its counters. The
final column includes original messages resolved by individual lookups
as well as full reconstructions.

### Server startup

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ready before compaction | 26.7 | 33.6 | 0 | 0 | 0 |
| Ready after compaction | 29.0 | 32.5 | 0 | 0 | 0 |
| Ready with five branches | 40.6 | 48.3 | 0 | 0 | 0 |
| Ready after SIGKILL | 29.6 | 30.6 | 0 | 0 | 0 |

### Browser actions

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Open before compaction, cold | 505.9 | 368.9 | 0 | 0 | 0 |
| Open before compaction, warm | 414.5 | 338.5 | 0 | 0 | 0 |
| Open original, cold | 589.6 | 298.6 | 0 | 0 | 0 |
| Open original for editing, cold | 589.3 | 295.8 | 0 | 0 | 0 |
| Open original, warm | 415.1 | 293.0 | 0 | 0 | 0 |
| Open after SIGKILL, cold | 548.3 | 643.5 | 0 | 0 | 0 |
| Open after SIGKILL, warm | 482.7 | 408.1 | 0 | 0 | 0 |
| Open fifth branch, cold | 907.7 | 300.1 | 8 → 0 | 0 | 0 |
| Open fifth branch, warm | 277.5 | 274.7 | 0 | 0 | 0 |
| Open Trajectory | 108.2 | 126.0 | 0 | 0 | 0 |
| Show request tab | 40.9 | 74.4 | — | — | — |
| Request fields settle | 1,247.8 | 155.2 | 14 → 0 | 14 → 0 | 10904 → 31 |
| Show first input | 204.4 | 59.9 | 2 → 0 | 2 → 0 | 1558 → 2 |
| Show historical result | 177.0 | 128.6 | 1 → 0 | 1 → 0 | 775 → 0 |
| Create independent Fork | 12,060.5 | 1,053.8 | 4 → 0 | 0 | 0 |
| Edit and retry, original | 634.2 | 956.3 | 4 → 0 | 0 | 0 |
| Regenerate, original | 599.0 | 574.2 | 1 → 0 | 0 | 0 |
| Edit and retry, fifth branch | 649.6 | 1,003.1 | 0 | 0 | 0 |
| Regenerate, fifth branch | 653.4 | 559.2 | 1 → 0 | 0 | 0 |
| Reopen for first send, before compaction | 561.3 | 337.1 | 0 | 0 | 0 |
| Send through visible reply, before compaction | 241.7 | 619.3 | 0 | 0 | 0 |
| Reopen for first send, after compaction | 590.3 | 303.0 | 0 | 0 | 0 |
| Send through visible reply, after compaction | 283.7 | 673.7 | 0 | 0 | 0 |
| Reopen for first send, fifth branch | 841.0 | 277.2 | 8 → 0 | 0 | 0 |
| Send through visible reply, fifth branch | 339.1 | 679.5 | 0 | 0 | 0 |
| Reopen for first send, after SIGKILL | 540.9 | 572.5 | 0 | 0 | 0 |
| Send through visible reply, after SIGKILL | 252.9 | 265.7 | 0 | 0 | 0 |
| Open, fifth branch, cold | 829.9 | 269.2 | 8 → 0 | 0 | 0 |
| Read older messages, fifth branch, cold | 885.6 | 548.2 | 0 | 0 | 0 |
| Show trajectory, fifth branch, cold | 160.0 | 142.2 | 0 | 0 | 0 |
| Open, fifth branch, warm | 319.4 | 272.3 | 0 | 0 | 0 |
| Read older messages, fifth branch, warm | 885.2 | 550.2 | 0 | 0 | 0 |
| Show trajectory, fifth branch, warm | 158.8 | 147.6 | 0 | 0 | 0 |

### Interrupted input

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Inspect interrupted input | 281.7 | 43.5 | 3 → 0 | 3 → 0 | 2341 → 32 |

### Trace timeline

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read timeline | 20.5 | 17.4 | 0 | 0 | 0 |
| Repeat timeline | 15.2 | 16.0 | 0 | 0 | 0 |

### Request before compaction

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read request summary | 113.0 | 13.3 | 1 → 0 | 1 → 0 | 1002 → 32 |
| Repeat summary | 107.2 | 1.2 | 1 → 0 | 1 → 0 | 1002 → 0 |
| First 16 messages | 109.0 | 5.3 | 1 → 0 | 1 → 0 | 1002 → 0 |
| Last two messages | 105.7 | 4.2 | 1 → 0 | 1 → 0 | 1002 → 2 |
| One message, fresh reader | 106.1 | 7.7 | 1 → 0 | 1 → 0 | 1002 → 1 |
| One message from last page | 128.8 | 0.6 | 1 → 0 | 1 → 0 | 1002 → 0 |
| Text of that message | 105.3 | 0.6 | 1 → 0 | 1 → 0 | 1002 → 0 |
| 96 KB text in a single message | 209.0 | 7.3 | 2 → 0 | 2 → 0 | 2004 → 1 |
| Complete RPC detail | 1,755.9 | 79.9 | 16 → 1 | 16 → 1 | 16032 → 1002 |
| Repeat complete detail | 1,778.0 | 51.5 | 16 → 0 | 16 → 0 | 16032 → 0 |

### Request after compaction

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read request summary | 169.3 | 8.6 | 2 → 0 | 2 → 0 | 1556 → 31 |
| Repeat summary | 161.6 | 1.0 | 2 → 0 | 2 → 0 | 1556 → 0 |
| First 16 messages | 82.9 | 3.4 | 1 → 0 | 1 → 0 | 779 → 0 |
| Last two messages | 80.5 | 2.9 | 1 → 0 | 1 → 0 | 779 → 2 |
| One message, fresh reader | 81.1 | 4.0 | 1 → 0 | 1 → 0 | 779 → 1 |
| One message from last page | 80.8 | 0.5 | 1 → 0 | 1 → 0 | 779 → 0 |
| Text of that message | 81.5 | 0.5 | 1 → 0 | 1 → 0 | 779 → 0 |
| Complete RPC detail | 4,892.0 | 57.3 | 62 → 1 | 62 → 1 | 48248 → 779 |
| Repeat complete detail | 4,885.8 | 38.8 | 62 → 0 | 62 → 0 | 48248 → 0 |

### Native tests in the development profile

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reconstruct model input | 80.0 | 63.9 | 2 → 1 | 1 | 1002 |
| Read complete frozen detail | 660.3 | 239.5 | 1 | 1 | 1002 |

## Reading complete text and details

The split read is one long message. Full reads cover the complete request
and its outcome. A repeat uses the same store. Timing cells give the median of each
per-stream statistic over successful runs. The first part
can include preparing all remaining bytes. Later percentiles include
only subsequent calls.

| Request | Bytes | Parts | First part before (ms) | First part after (ms) | Later parts p50 before (ms) | After (ms) | Later parts p95 before (ms) | After (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pre split | 96885 | 2 | 104.7 | 5.6 | 104.1 | 1.6 | 104.1 | 1.6 |
| Pre full | 1044646 | 16 | 110.6 | 32.2 | 108.8 | 3.1 | 115.6 | 3.5 |
| Pre full-warm | 1044646 | 16 | 109.8 | 4.0 | 110.7 | 3.1 | 114.3 | 3.6 |
| Post full | 753671 | 12 | 549.8 | 22.8 | 395.4 | 3.1 | 397.8 | 3.4 |
| Post full-warm | 753671 | 12 | 554.2 | 4.1 | 393.4 | 3.1 | 397.9 | 3.4 |
