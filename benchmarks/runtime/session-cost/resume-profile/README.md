# Long history measurements

The [experiment](../history-reads.md) describes the sessions and the user
actions. These tables compare the same four pairs of **100,000** seeded
messages. Each pair uses an exact copy of a stopped session written
by the reference build. The order alternates. [Pair 1](pairs1.jsonl)
and [pair 3](pairs3.jsonl) start with the reference. [Pair 2](pairs2.jsonl)
and [pair 4](pairs4.jsonl) start with the revised server.

Times are in milliseconds. A slash separates the sample median and
nearest-rank p95. With four observations the p95 equals the slowest
sample. Parentheses show the minimum and maximum. An error time measures
a refusal. It never enters a success percentile. An em dash means that
the operation did not occur or there is no measurement. A count without
an arrow applies to both servers. An arrow leads from the original count
to the revised count. Multiple values within a count column give the range.

## Browser opening times

Visible requires two consecutive frames in which the displayed answer
passes a hit test. Editable requires an editable message field and a usable
Edit control. Interactive includes the subscription where one is needed.
Reopening to send, to edit or to page starts on a separate cold copy.
Every warm observation starts in a new browser context on the same server.

| Conversation | Process | Visible before | Visible after | Editable before | Editable after | Interactive before | Interactive after | Resume RPC before | Resume RPC after |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Before compaction | Cold | 269.4 / 316.7 | 288.9 / 295.5 | 671.1 / 751.4 | 349.7 / 391.8 | 671.1 / 751.5 | 349.7 / 391.8 | 371.7 / 383.7 | — |
| Before compaction | Warm | 232.0 / 279.9 | 275.9 / 312.3 | 299.7 / 344.1 | 312.1 / 348.9 | 299.8 / 344.1 | 312.1 / 348.9 | 11.2 / 12.6 | — |
| Before compaction | Fresh for send | 273.6 / 287.0 | 281.9 / 295.7 | 674.8 / 699.4 | 342.4 / 394.3 | 674.8 / 699.4 | 342.4 / 394.3 | 367.6 / 385.2 | — |
| After compaction | Cold | 254.0 / 300.7 | 319.5 / 352.3 | 1,149.7 / 1,186.1 | 336.1 / 369.0 | 1,149.8 / 1,186.2 | 336.1 / 369.0 | 773.0 / 810.5 | — |
| After compaction | Warm | 234.6 / 239.7 | 311.9 / 336.0 | 261.8 / 266.8 | 326.5 / 350.1 | 261.8 / 266.9 | 326.5 / 350.1 | 11.8 / 14.0 | — |
| After compaction | Fresh for send | 261.1 / 263.2 | 315.1 / 324.6 | 1,158.0 / 1,167.1 | 337.8 / 370.9 | 1,158.0 / 1,167.2 | 337.9 / 370.9 | 788.0 / 817.9 | — |
| After compaction | Fresh for edit | 262.8 / 266.3 | 318.4 / 330.6 | 1,163.7 / 1,180.3 | 333.9 / 345.1 | 1,163.8 / 1,180.4 | 333.9 / 345.2 | 796.8 / 820.0 | — |
| Fifth branch | Cold | 25,528.2 / 25,881.0 | 441.6 / 453.1 | 30,266.5 / 30,892.7 | 460.4 / 472.1 | 30,266.5 / 30,892.8 | 460.5 / 472.2 | 29,834.7 / 30,116.2 | — |
| Fifth branch | Warm | 245.2 / 262.4 | 431.5 / 434.6 | 268.6 / 284.2 | 448.9 / 452.9 | 268.7 / 284.3 | 448.9 / 452.9 | 10.0 / 12.0 | — |
| Fifth branch | Fresh for send | 25,262.8 / 25,639.6 | 440.9 / 480.9 | 29,808.0 / 30,118.5 | 457.7 / 500.0 | 29,808.1 / 30,118.6 | 457.7 / 500.0 | 29,375.3 / 29,775.5 | — |
| Fifth branch | Fresh for paging | 25,309.8 / 25,631.8 | 436.5 / 452.4 | 30,033.2 / 30,189.4 | 454.0 / 473.4 | 30,033.2 / 30,189.5 | 454.0 / 473.4 | 29,401.3 / 29,844.7 | — |
| Fifth branch | Warm for paging | 229.5 / 249.8 | 427.7 / 450.5 | 252.3 / 273.8 | 445.3 / 470.4 | 252.4 / 273.8 | 445.3 / 470.4 | 11.4 / 12.2 | — |
| After SIGKILL | Cold | 277.2 / 309.7 | 266.0 / 272.2 | 1,159.2 / 1,196.2 | 965.1 / 1,197.9 | 1,159.4 / 1,196.3 | 965.2 / 1,197.9 | 756.6 / 794.5 | 426.7 / 451.4 |
| After SIGKILL | Warm | 237.7 / 245.8 | 304.2 / 310.1 | 266.5 / 275.7 | 382.7 / 399.9 | 266.5 / 275.7 | 382.7 / 400.0 | 11.2 / 13.7 | — |
| After SIGKILL | Fresh for send | 268.6 / 291.9 | 287.2 / 320.0 | 1,177.0 / 1,198.7 | 985.8 / 1,208.4 | 1,177.1 / 1,198.8 | 985.9 / 1,208.5 | 782.6 / 822.9 | 426.8 / 432.8 |

## On-demand execution

The resume columns count and sum `thread/resume` calls during the action.
An edit from an idle window can require both a parent and a successor
attachment. Both clocks start at the click. The first stops when the fixture
receives the model request. The second stops when the reply is visible.
Fork opens a new session and makes no model request. The action totals
in the next section include its time to open.

| Action | Resumes during action | Resume time before | Resume time after | Provider reached before | Provider reached after | Visible reply before | Visible reply after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Send through visible reply, before compaction | 0 → 1 | — | 178.5 / 193.4 | 1,535.7 / 1,582.1 | 2,021.9 / 2,049.8 | 1,996.3 / 2,053.1 | 2,497.6 / 2,536.8 |
| Send through visible reply, after compaction | 0 → 1 | — | 346.2 / 349.1 | 6,531.0 / 6,571.6 | 1,524.5 / 1,536.1 | 6,773.9 / 6,802.8 | 1,727.9 / 1,738.5 |
| Send through visible reply, fifth branch | 0 → 1 | — | 1,876.3 / 1,889.7 | 7,091.9 / 7,172.2 | 5,055.0 / 5,217.2 | 8,576.1 / 8,590.0 | 5,179.8 / 5,326.5 |
| Send through visible reply, after SIGKILL | 0 → 0 | — | — | 6,555.2 / 6,571.2 | 843.5 / 854.7 | 6,789.1 / 6,803.7 | 1,066.4 / 1,076.5 |
| Create independent Fork | 1 → 2 | 26,783.5 / 26,892.7 | 2,693.5 / 2,757.2 | — | — | — | — |
| Edit and retry, original | 1 → 2 | 7,889.4 / 7,933.7 | 1,724.7 / 1,730.7 | 20,322.0 / 20,803.3 | 6,564.6 / 6,632.8 | 22,409.2 / 22,868.9 | 6,741.1 / 6,803.4 |
| Regenerate, original | 1 → 1 | 7,911.9 / 7,924.9 | 1,303.3 / 1,351.2 | 21,671.2 / 21,699.4 | 7,918.6 / 7,979.0 | 23,746.1 / 23,853.2 | 8,100.1 / 8,143.8 |
| Edit and retry, fifth branch | 1 → 2 | 7,921.7 / 7,927.0 | 3,137.2 / 3,142.3 | 20,120.7 / 20,277.2 | 8,180.8 / 8,218.5 | 22,235.3 / 22,275.9 | 8,332.8 / 8,359.1 |
| Regenerate, fifth branch | 1 → 1 | 7,879.9 / 7,908.9 | 1,292.5 / 1,304.9 | 21,809.2 / 22,006.2 | 7,847.9 / 7,918.5 | 23,919.6 / 24,133.0 | 8,013.5 / 8,099.0 |

## Measurements and work counts

The counters span one operation through settlement. RPCs can overlap.
The row for a visible request tab and the row for settled fields are two
clocks on the same read. Only the latter reports its counters. The
final column includes original messages resolved by individual lookups
as well as full reconstructions.

### Server startup

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ready before compaction | 28.7 / 36.6 (26.7–36.6) | 25.9 / 31.3 (24.4–31.3) | 0 | 0 | 0 |
| Ready after compaction | 33.5 / 36.2 (26.8–36.2) | 43.5 / 53.6 (39.7–53.6) | 0 | 0 | 0 |
| Ready with five branches | 45.2 / 79.8 (39.9–79.8) | 45.9 / 47.4 (42.1–47.4) | 0 | 0 | 0 |
| Ready after SIGKILL | 36.9 / 42.8 (27.5–42.8) | 27.4 / 32.6 (24.8–32.6) | 0 | 0 | 0 |

### Browser actions

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Open before compaction, cold | 671.1 / 751.5 (653.3–751.5) | 349.7 / 391.8 (314.9–391.8) | 0 | 0 | 0 |
| Open before compaction, warm | 299.8 / 344.1 (297.6–344.1) | 312.1 / 348.9 (296.2–348.9) | 0 | 0 | 0 |
| Open original, cold | 1,149.8 / 1,186.2 (1,136.1–1,186.2) | 336.1 / 369.0 (332.7–369.0) | 0 | 0 | 0 |
| Open original for editing, cold | 1,163.8 / 1,180.4 (1,156.8–1,180.4) | 333.9 / 345.2 (317.5–345.2) | 0 | 0 | 0 |
| Open original, warm | 261.8 / 266.9 (257.4–266.9) | 326.5 / 350.1 (305.9–350.1) | 0 | 0 | 0 |
| Open after SIGKILL, cold | 1,159.4 / 1,196.3 (1,156.5–1,196.3) | 965.2 / 1,197.9 (704.0–1,197.9) | 0 | 0 | 0 |
| Open after SIGKILL, warm | 266.5 / 275.7 (253.6–275.7) | 382.7 / 400.0 (378.5–400.0) | 0 | 0 | 0 |
| Open fifth branch, cold | 30,266.5 / 30,892.8 (29,252.4–30,892.8) | 460.5 / 472.2 (455.4–472.2) | 4 → 0 | 0 | 0 |
| Open fifth branch, warm | 268.7 / 284.3 (262.3–284.3) | 448.9 / 452.9 (445.4–452.9) | 0 | 0 | 0 |
| Open Trajectory | 355.8 / 366.4 (342.0–366.4) | 366.6 / 372.1 (362.8–372.1) | 0 | 0 | 0 |
| Show request tab | 64.2 / 69.2 (56.1–69.2) | 65.0 / 74.4 (55.6–74.4) | — | — | — |
| Request fields settle | 1,433.6 / 1,504.0 (1,425.2–1,504.0) | 145.7 / 234.8 (136.0–234.8) | 14 → 0 | 14 → 0 | 10708 → 31 |
| Show first input | 229.8 / 238.2 (218.0–238.2) | 67.4 / 76.5 (55.1–76.5) | 2 → 0 | 2 → 0 | 1530 → 2 |
| Show historical result | 273.7 / 292.9 (262.0–292.9) | 194.6 / 201.3 (187.3–201.3) | 1 → 0 | 1 → 0 | 761 → 0 |
| Create independent Fork | 114,549.3 / 123,326.0 (113,230.9–123,326.0) | 16,855.1 / 17,086.0 (16,611.5–17,086.0) | 4 → 0 | 0 | 0 |
| Edit and retry, original | 22,409.2 / 22,868.9 (20,146.5–22,868.9) | 6,741.1 / 6,803.4 (6,717.2–6,803.4) | 4 → 0 | 0 | 0 |
| Regenerate, original | 23,746.1 / 23,853.2 (23,702.9–23,853.2) | 8,100.1 / 8,143.8 (8,032.3–8,143.8) | 1 → 0 | 0 | 0 |
| Edit and retry, fifth branch | 22,235.3 / 22,275.9 (22,168.0–22,275.9) | 8,332.8 / 8,359.1 (8,267.6–8,359.1) | 0 | 0 | 0 |
| Regenerate, fifth branch | 23,919.6 / 24,133.0 (23,772.5–24,133.0) | 8,013.5 / 8,099.0 (7,964.6–8,099.0) | 1 → 0 | 0 | 0 |
| Reopen for first send, before compaction | 674.8 / 699.4 (670.9–699.4) | 342.4 / 394.3 (308.7–394.3) | 0 | 0 | 0 |
| Send through visible reply, before compaction | 1,996.3 / 2,053.1 (1,930.2–2,053.1) | 2,497.6 / 2,536.8 (2,461.7–2,536.8) | 0 | 0 | 0 |
| Reopen for first send, after compaction | 1,158.0 / 1,167.2 (1,143.7–1,167.2) | 337.9 / 370.9 (332.5–370.9) | 0 | 0 | 0 |
| Send through visible reply, after compaction | 6,773.9 / 6,802.8 (6,739.3–6,802.8) | 1,727.9 / 1,738.5 (1,721.3–1,738.5) | 0 | 0 | 0 |
| Reopen for first send, fifth branch | 29,808.1 / 30,118.6 (29,515.1–30,118.6) | 457.7 / 500.0 (450.4–500.0) | 4 → 0 | 0 | 0 |
| Send through visible reply, fifth branch | 8,576.1 / 8,590.0 (6,983.3–8,590.0) | 5,179.8 / 5,326.5 (5,066.8–5,326.5) | 0 | 0 | 0 |
| Reopen for first send, after SIGKILL | 1,177.1 / 1,198.8 (1,158.1–1,198.8) | 985.9 / 1,208.5 (705.7–1,208.5) | 0 | 0 | 0 |
| Send through visible reply, after SIGKILL | 6,789.1 / 6,803.7 (6,741.5–6,803.7) | 1,066.4 / 1,076.5 (1,031.5–1,076.5) | 0 | 0 | 0 |
| Open, fifth branch, cold | 30,033.2 / 30,189.5 (29,170.2–30,189.5) | 454.0 / 473.4 (448.6–473.4) | 4 → 0 | 0 | 0 |
| Read older messages, fifth branch, cold | 52,492.9 / 53,375.0 (52,322.2–53,375.0) | 536.6 / 617.8 (532.2–617.8) | 0 | 0 | 0 |
| Show trajectory, fifth branch, cold | 1,872.4 / 1,901.8 (1,868.1–1,901.8) | 855.0 / 862.7 (846.8–862.7) | 0 | 0 | 0 |
| Open, fifth branch, warm | 252.4 / 273.8 (250.9–273.8) | 445.3 / 470.4 (438.1–470.4) | 0 | 0 | 0 |
| Read older messages, fifth branch, warm | 49,324.6 / 49,343.5 (49,312.3–49,343.5) | 566.3 / 571.4 (533.4–571.4) | 0 | 0 | 0 |
| Show trajectory, fifth branch, warm | 1,869.5 / 1,896.0 (1,865.5–1,896.0) | 848.3 / 860.8 (837.8–860.8) | 0 | 0 | 0 |

### Interrupted input

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Inspect interrupted input | 565.7 / 573.6 (557.8–573.6) | 356.8 / 361.4 (347.6–361.4) | 3 → 0 | 3 → 0 | 2299 → 32 |

### Trace timeline

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read timeline | 279.2 / 281.1 (278.1–281.1) | 280.0 / 282.4 (273.8–282.4) | 0 | 0 | 0 |
| Repeat timeline | 267.5 / 267.8 (265.9–267.8) | 270.7 / 271.7 (266.3–271.7) | 0 | 0 | 0 |

### Request before compaction

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read request summary | failed 4/4 6,257.2 / 6,278.0 (6,248.4–6,278.0) | 190.6 / 196.2 (189.1–196.2) | 1 → 0 | 1 → 0 | 100002 → 32 |
| Repeat summary | failed 4/4 6,257.7 / 6,277.0 (6,250.5–6,277.0) | 12.7 / 14.4 (12.5–14.4) | 1 → 0 | 1 → 0 | 100002 → 0 |
| First 16 messages | failed 4/4 6,188.8 / 6,198.7 (6,175.4–6,198.7) | 5.7 / 10.5 (5.5–10.5) | 1 → 0 | 1 → 0 | 100002 → 0 |
| Last two messages | failed 4/4 6,184.9 / 6,196.5 (6,156.1–6,196.5) | 171.1 / 174.7 (169.7–174.7) | 1 → 0 | 1 → 0 | 100002 → 2 |
| One message, fresh reader | failed 4/4 6,194.5 / 6,207.3 (6,181.2–6,207.3) | 153.3 / 154.1 (152.9–154.1) | 1 → 0 | 1 → 0 | 100002 → 1 |
| One message from last page | failed 4/4 6,196.0 / 6,231.8 (6,167.2–6,231.8) | 0.7 / 0.8 (0.6–0.8) | 1 → 0 | 1 → 0 | 100002 → 0 |
| Text of that message | failed 4/4 6,192.6 / 6,221.9 (6,182.8–6,221.9) | 0.6 / 0.7 (0.6–0.7) | 1 → 0 | 1 → 0 | 100002 → 0 |
| 96 KB text in a single message | failed 4/4 6,201.2 / 6,211.7 (6,194.7–6,211.7) | 167.0 / 167.0 (165.5–167.0) | 1 → 0 | 1 → 0 | 100002 → 1 |
| Complete RPC detail | failed 4/4 6,217.6 / 6,246.0 (6,199.5–6,246.0) | 6,523.5 / 6,616.5 (6,455.1–6,616.5) | 1 | 1 | 100002 |
| Repeat complete detail | failed 4/4 6,220.9 / 6,235.6 (6,211.2–6,235.6) | 4,514.6 / 4,588.2 (4,484.9–4,588.2) | 1 → 0 | 1 → 0 | 100002 → 0 |

### Request after compaction

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read request summary | 187.1 / 187.7 (185.3–187.7) | 52.5 / 53.3 (51.6–53.3) | 2 → 0 | 2 → 0 | 1528 → 31 |
| Repeat summary | 183.1 / 184.0 (182.7–184.0) | 1.9 / 2.0 (1.4–2.0) | 2 → 0 | 2 → 0 | 1528 → 0 |
| First 16 messages | 97.6 / 103.7 (97.2–103.7) | 5.4 / 5.5 (5.3–5.5) | 1 → 0 | 1 → 0 | 765 → 0 |
| Last two messages | 93.2 / 94.7 (92.7–94.7) | 17.4 / 17.8 (17.2–17.8) | 1 → 0 | 1 → 0 | 765 → 2 |
| One message, fresh reader | 93.9 / 94.9 (93.5–94.9) | 19.1 / 19.9 (18.8–19.9) | 1 → 0 | 1 → 0 | 765 → 1 |
| One message from last page | 93.4 / 109.8 (93.0–109.8) | 0.7 / 0.8 (0.5–0.8) | 1 → 0 | 1 → 0 | 765 → 0 |
| Text of that message | 92.9 / 93.9 (92.3–93.9) | 0.6 / 0.6 (0.5–0.6) | 1 → 0 | 1 → 0 | 765 → 0 |
| Complete RPC detail | 5,661.6 / 5,690.0 (5,635.4–5,690.0) | 79.3 / 82.4 (78.8–82.4) | 62 → 1 | 62 → 1 | 47380 → 765 |
| Repeat complete detail | 5,675.6 / 5,705.6 (5,668.8–5,705.6) | 37.6 / 39.2 (36.9–39.2) | 62 → 0 | 62 → 0 | 47380 → 0 |

### Native tests in the development profile

| Operation | Before (ms) | After (ms) | Full inputs | Reconstructions | Originals resolved |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reconstruct model input | 6,611.6 / 6,632.4 (6,576.1–6,632.4) | 5,228.7 / 5,275.6 (5,225.6–5,275.6) | 2 → 1 | 1 | 100002 |
| Read complete frozen detail | failed 4/4 | 17,359.7 / 17,410.6 (17,248.2–17,410.6) | 1 after | 1 after | 100002 after |

## Reading complete text and details

The split read is one long message. Full reads cover the complete request
and its outcome. A repeat uses the same store. Timing cells give the median of each
per-stream statistic over successful runs. The first part
can include preparing all remaining bytes. Later percentiles include
only subsequent calls.

| Request | Bytes | Parts | First part before (ms) | First part after (ms) | Later parts p50 before (ms) | After (ms) | Later parts p95 before (ms) | After (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pre split | 96885 | 2 | — | 165.3 | — | 1.5 | — | 1.5 |
| Pre full | 94419675 | 1441 | — | 1,931.7 | — | 3.0 | — | 4.4 |
| Pre full-warm | 94419675 | 1441 | — | 4.4 | — | 3.0 | — | 4.2 |
| Post full | 743497 | 12 | 632.5 | 44.7 | 457.3 | 3.0 | 461.5 | 3.4 |
| Post full-warm | 743497 | 12 | 633.5 | 3.9 | 457.8 | 3.0 | 468.4 | 3.4 |

## Where the server spent time

These scopes cover the action containing the sole execution attachment
in each fresh-open and first-send pair. An idle window moves the measured
scope from opening to sending. When that happens, the revised column also
includes preparing the model call. The two columns can therefore include
different work. Use the combined clock in the [main report](../history-reads.md)
for the cost of reaching the model from a cold session.

Timers measure total elapsed time across calls. Nested timers include
their children and concurrent work can overlap. The final rows count
events. A missing timer counts as
zero calls. The [reference overlay](before.patch) and
[revised overlay](after.patch) show the measured boundaries.

### Before compaction

| Scope | Calls before | Calls after | Time before (ms) | Time after (ms) |
| --- | ---: | ---: | ---: | ---: |
| `attach` | 1 | 1 | 335.9 / 346.9 | 133.5 / 142.0 |
| `bridge` | 1 | 1 | 0.5 / 0.5 | 0.5 / 0.5 |
| `child_reports` | 1 | 1 | 0.2 / 0.2 | 0.1 / 0.1 |
| `compose_access` | 1 | 1 | 219.1 / 230.4 | 106.6 / 110.5 |
| `head_frontier` | 1 | 3 | 0.0 / 0.0 | 0.1 / 0.1 |
| `history_originals` | 1 | 5 | 0.0 / 0.0 | 0.1 / 0.1 |
| `inbound_receipts` | 2 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `initialize` | 1 | 1 | 1.4 / 2.2 | 0.9 / 1.1 |
| `initialize_lineage` | 1 | 0 | 0.5 / 1.5 | 0.0 / 0.0 |
| `load_bootstrap_history` | 1 | 0 | 0.3 / 0.3 | 0.0 / 0.0 |
| `load_canonical_through` | 0 | 1 | 0.0 / 0.0 | 0.1 / 0.1 |
| `load_ledger_segments` | 0 | 1 | 0.0 / 0.0 | 0.3 / 0.3 |
| `load_messages` | 0 | 1 | 0.0 / 0.0 | 0.0 / 0.1 |
| `load_request_permission_state` | 1 | 1 | 205.7 / 218.2 | 98.5 / 101.9 |
| `load_seed_provenance` | 0 | 1 | 0.0 / 0.0 | 0.2 / 0.3 |
| `load_surface_history` | 2 | 0 | 0.3 / 0.3 | 0.0 / 0.0 |
| `manager` | 1 | 1 | 335.8 / 346.7 | 133.4 / 141.9 |
| `manager_compose` | 1 | 1 | 334.8 / 345.9 | 231.6 / 233.2 |
| `message_header_page` | 2 | 2 | 0.4 / 0.4 | 0.4 / 0.4 |
| `native_history` | 0 | 4 | 0.0 / 0.0 | 624.6 / 628.1 |
| `observation_read_cut` | 2 | 2 | 0.1 / 0.1 | 0.1 / 0.1 |
| `permission_restore` | 1 | 1 | 205.7 / 218.2 | 98.6 / 101.9 |
| `projected_history` | 0 | 4 | 0.0 / 0.0 | 764.9 / 789.5 |
| `projection_activation` | 0 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `projection_head` | 1 | 0 | 0.0 / 0.0 | 0.0 / 0.0 |
| `projection_timeline` | 1 | 0 | 0.2 / 0.2 | 0.0 / 0.0 |
| `reconcile_recovery` | 1 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `reconstruct_recovery` | 1 | 1 | 0.4 / 0.4 | 0.3 / 0.3 |
| `recover_owned` | 1 | 1 | 0.4 / 0.5 | 0.3 / 0.3 |
| `runtime_init` | 1 | 1 | 208.5 / 220.7 | 100.6 / 104.1 |
| `selected_history` | 0 | 4 | 0.0 / 0.0 | 624.6 / 628.1 |
| `timeline_page` | 1 | 1 | 0.2 / 0.2 | 0.1 / 0.2 |
| `validate_append_identities` | 1 | 2 | 0.1 / 0.1 | 0.1 / 0.1 |
| `validate_head` | 1 | 1 | 0.1 / 0.1 | 0.1 / 0.1 |
| `verify_lineage` | 1 | 0 | 0.0 / 0.0 | 0.0 / 0.0 |
| `resume_surface_rows` | 0 | 0 | — | — |
| `resume_canonical_decoded` | 0 | 0 | — | — |
| `resume_bootstrap_rows` | 0 | 0 | — | — |
| `lineage_messages` | 0 | 0 | — | — |
| `parent_reads` | 0 | 0 | — | — |
| `frozen_inputs` | 0 | 0 | — | — |
| `reconstructions` | 0 | 0 | — | — |
| `statements` | 1474 | 1701–1703 | — | — |
| `open_attempts` | 8 | 16 | — | — |

The scopes are nested. Times include inner work and may overlap.


### After compaction

| Scope | Calls before | Calls after | Time before (ms) | Time after (ms) |
| --- | ---: | ---: | ---: | ---: |
| `attach` | 1 | 1 | 751.5 / 781.1 | 292.6 / 295.8 |
| `bridge` | 1 | 1 | 1.5 / 2.0 | 1.4 / 1.5 |
| `child_reports` | 1 | 1 | 0.1 / 0.2 | 0.1 / 0.1 |
| `compose_access` | 1 | 1 | 710.9 / 737.9 | 366.7 / 373.0 |
| `head_frontier` | 1 | 3 | 345.4 / 371.7 | 338.6 / 344.4 |
| `history_originals` | 1 | 5 | 345.4 / 371.7 | 340.8 / 346.5 |
| `inbound_receipts` | 2 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `initialize` | 1 | 1 | 3.1 / 4.0 | 2.4 / 2.5 |
| `initialize_lineage` | 1 | 0 | 0.4 / 0.6 | 0.0 / 0.0 |
| `load_bootstrap_history` | 1 | 0 | 0.2 / 0.2 | 0.0 / 0.0 |
| `load_canonical_through` | 0 | 1 | 0.0 / 0.0 | 0.1 / 0.1 |
| `load_checkpoint` | 1 | 0 | 329.5 / 338.2 | 0.0 / 0.0 |
| `load_ledger_segments` | 0 | 1 | 0.0 / 0.0 | 0.3 / 0.3 |
| `load_messages` | 0 | 1 | 0.0 / 0.0 | 0.0 / 0.1 |
| `load_request_permission_state` | 1 | 1 | 19.2 / 20.7 | 18.6 / 18.9 |
| `load_seed_provenance` | 0 | 1 | 0.0 / 0.0 | 1.8 / 1.8 |
| `load_surface_history` | 2 | 0 | 0.2 / 0.3 | 0.0 / 0.0 |
| `manager` | 1 | 1 | 751.4 / 780.9 | 292.4 / 295.7 |
| `manager_compose` | 1 | 1 | 750.5 / 780.0 | 407.0 / 412.2 |
| `message_header_page` | 2 | 2 | 1.7 / 2.0 | 1.6 / 1.7 |
| `native_history` | 0 | 4 | 0.0 / 0.0 | 719.4 / 723.8 |
| `observation_read_cut` | 2 | 2 | 0.1 / 0.1 | 0.1 / 0.1 |
| `permission_restore` | 1 | 1 | 351.3 / 359.4 | 19.6 / 19.9 |
| `projected_history` | 0 | 4 | 0.0 / 0.0 | 722.0 / 726.9 |
| `projection_activation` | 0 | 1 | 0.0 / 0.0 | 1.0 / 1.0 |
| `projection_head` | 1 | 0 | 329.8 / 338.4 | 0.0 / 0.0 |
| `projection_timeline` | 2 | 0 | 2.1 / 2.8 | 0.0 / 0.0 |
| `reconcile_recovery` | 1 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `reconstruct_recovery` | 1 | 1 | 346.4 / 373.1 | 337.8 / 343.2 |
| `recover_owned` | 1 | 1 | 346.5 / 373.2 | 337.8 / 343.2 |
| `runtime_init` | 1 | 1 | 704.0 / 732.2 | 360.6 / 366.4 |
| `selected_history` | 0 | 4 | 0.0 / 0.0 | 719.4 / 723.8 |
| `timeline_page` | 2 | 2 | 2.1 / 2.8 | 1.7 / 1.7 |
| `validate_head` | 1 | 1 | 346.2 / 372.8 | 337.5 / 343.0 |
| `verify_lineage` | 1 | 0 | 0.0 / 0.0 | 0.0 / 0.0 |
| `resume_surface_rows` | 0 | 0 | — | — |
| `resume_canonical_decoded` | 0 | 0 | — | — |
| `resume_bootstrap_rows` | 0 | 0 | — | — |
| `lineage_messages` | 0 | 0 | — | — |
| `parent_reads` | 0 | 0 | — | — |
| `frozen_inputs` | 0 | 0 | — | — |
| `reconstructions` | 0 | 0 | — | — |
| `statements` | 3228 | 104392 | — | — |
| `open_attempts` | 8 | 15 | — | — |

The scopes are nested. Times include inner work and may overlap.


### Fifth branch

| Scope | Calls before | Calls after | Time before (ms) | Time after (ms) |
| --- | ---: | ---: | ---: | ---: |
| `attach` | 1 | 1 | 29,328.5 / 29,727.3 | 1,819.9 / 1,837.1 |
| `bridge` | 1 | 1 | 1,114.0 / 1,129.5 | 5.3 / 6.3 |
| `child_reports` | 13 | 1 | 6,293.1 / 6,737.2 | 204.8 / 205.9 |
| `code_mode_history` | 13 | 1 | 9.1 / 11.5 | 0.1 / 0.1 |
| `compose_access` | 1 | 1 | 24,239.5 / 24,406.2 | 1,342.2 / 1,391.6 |
| `head_frontier` | 1 | 3 | 0.9 / 1.2 | 0.4 / 0.4 |
| `history_originals` | 1 | 7 | 0.3 / 0.4 | 333.0 / 342.4 |
| `inbound_receipts` | 13 | 1 | 5,488.2 / 5,516.5 | 270.7 / 273.7 |
| `initialize` | 1 | 1 | 2,024.4 / 2,122.7 | 523.5 / 532.3 |
| `lineage_turns` | 13 | 1 | 1,216.0 / 1,241.5 | 316.1 / 338.5 |
| `load_bootstrap_history` | 2 | 0 | 4,821.6 / 5,040.9 | 0.0 / 0.0 |
| `load_canonical_through` | 13 | 1 | 22,886.5 / 23,518.2 | 442.8 / 459.3 |
| `load_checkpoint` | 2 | 1 | 695.7 / 788.0 | 320.9 / 321.9 |
| `load_ledger_segments` | 13 | 5 | 6.0 / 6.4 | 0.4 / 0.4 |
| `load_request_permission_state` | 1 | 1 | 20.7 / 29.5 | 22.0 / 27.2 |
| `load_surface_history` | 13 | 0 | 7,688.8 / 8,106.9 | 0.0 / 0.0 |
| `manager` | 1 | 1 | 29,328.4 / 29,727.3 | 1,819.8 / 1,837.0 |
| `manager_compose` | 1 | 1 | 29,326.8 / 29,725.7 | 1,931.0 / 1,978.5 |
| `message_header_page` | 2 | 2 | 589.6 / 595.0 | 5.1 / 6.2 |
| `native_adopted_batches` | 13 | 1 | 1.6 / 1.7 | 0.1 / 0.1 |
| `native_history` | 0 | 4 | 0.0 / 0.0 | 1,283.6 / 1,327.3 |
| `observation_read_cut` | 2 | 2 | 436.7 / 449.5 | 4.6 / 6.3 |
| `parent_history` | 13 | 1 | 3,802.8 / 3,835.7 | 5.6 / 6.0 |
| `permission_restore` | 1 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `projected_history` | 0 | 4 | 0.0 / 0.0 | 1,606.9 / 1,767.2 |
| `projection_activation` | 0 | 3 | 0.0 / 0.0 | 332.8 / 342.2 |
| `projection_head` | 1 | 0 | 0.0 / 0.0 | 0.0 / 0.0 |
| `read_at_cut` | 13 | 1 | 156,219.7 / 158,531.9 | 1,675.6 / 1,719.0 |
| `reconcile_recovery` | 1 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `reconstruct_recovery` | 1 | 1 | 201.8 / 255.8 | 117.5 / 118.5 |
| `recover_owned` | 1 | 1 | 201.8 / 255.8 | 117.5 / 118.5 |
| `responses` | 13 | 1 | 40.3 / 41.8 | 3.0 / 3.6 |
| `runtime_init` | 1 | 1 | 21,066.0 / 21,090.0 | 1,191.5 / 1,230.9 |
| `selected_history` | 0 | 4 | 0.0 / 0.0 | 1,283.6 / 1,327.3 |
| `selected_projections` | 13 | 1 | 473.2 / 493.1 | 430.1 / 431.8 |
| `shared_history` | 0 | 22 | 0.0 / 0.0 | 9,032.2 / 9,298.6 |
| `timeline_page` | 14 | 2 | 8.7 / 10.7 | 2.2 / 2.3 |
| `validate_append_identities` | 1 | 2 | 195.3 / 243.9 | 228.8 / 230.4 |
| `validate_current_dependencies` | 1 | 1 | 13.5 / 17.5 | 11.3 / 11.9 |
| `validate_fork_bootstrap` | 0 | 1 | 0.0 / 0.0 | 523.4 / 532.3 |
| `validate_head` | 1 | 1 | 196.2 / 245.1 | 117.3 / 118.2 |
| `resume_surface_rows` | 1300169 | 0 | — | — |
| `resume_canonical_decoded` | 1300169 | 200026 | — | — |
| `resume_bootstrap_rows` | 100013 | 100013 | — | — |
| `lineage_messages` | 1300169 | 100013 | — | — |
| `parent_reads` | 13 | 1 | — | — |
| `frozen_inputs` | 4 | 0 | — | — |
| `reconstructions` | 0 | 0 | — | — |
| `statements` | 2306 | 3179 | — | — |
| `open_attempts` | 20 | 38 | — | — |

The scopes are nested. Times include inner work and may overlap.


### After SIGKILL

| Scope | Calls before | Calls after | Time before (ms) | Time after (ms) |
| --- | ---: | ---: | ---: | ---: |
| `attach` | 1 | 1 | 746.6 / 778.3 | 392.7 / 396.3 |
| `bridge` | 1 | 1 | 1.5 / 1.6 | 1.5 / 1.5 |
| `child_reports` | 1 | 1 | 0.1 / 0.3 | 0.1 / 0.1 |
| `compose_access` | 1 | 1 | 728.4 / 760.0 | 375.2 / 379.6 |
| `head_frontier` | 1 | 1 | 355.6 / 388.7 | 337.8 / 343.2 |
| `history_originals` | 1 | 2 | 355.6 / 388.7 | 338.8 / 344.3 |
| `inbound_receipts` | 2 | 1 | 0.0 / 0.0 | 0.0 / 0.0 |
| `initialize` | 1 | 1 | 3.9 / 4.1 | 2.6 / 2.9 |
| `initialize_lineage` | 1 | 0 | 0.5 / 0.7 | 0.0 / 0.0 |
| `load_bootstrap_history` | 1 | 0 | 0.2 / 0.2 | 0.0 / 0.0 |
| `load_canonical_through` | 0 | 1 | 0.0 / 0.0 | 0.1 / 0.1 |
| `load_checkpoint` | 1 | 0 | 326.5 / 338.5 | 0.0 / 0.0 |
| `load_request_permission_state` | 1 | 1 | 19.7 / 20.5 | 18.9 / 20.4 |
| `load_seed_provenance` | 0 | 1 | 0.0 / 0.0 | 1.9 / 2.2 |
| `load_surface_history` | 2 | 0 | 0.3 / 0.3 | 0.0 / 0.0 |
| `manager` | 1 | 1 | 746.5 / 778.3 | 392.6 / 396.2 |
| `manager_compose` | 1 | 1 | 745.6 / 777.4 | 391.8 / 395.4 |
| `message_header_page` | 2 | 2 | 1.7 / 1.8 | 1.6 / 1.6 |
| `observation_read_cut` | 2 | 2 | 0.1 / 0.1 | 0.1 / 0.1 |
| `permission_restore` | 1 | 1 | 347.8 / 360.7 | 20.0 / 21.5 |
| `projection_activation` | 0 | 1 | 0.0 / 0.0 | 1.1 / 1.1 |
| `projection_head` | 1 | 0 | 326.7 / 338.8 | 0.0 / 0.0 |
| `projection_timeline` | 2 | 0 | 2.8 / 2.8 | 0.0 / 0.0 |
| `reconcile_recovery` | 1 | 1 | 6.4 / 7.0 | 6.3 / 6.3 |
| `reconstruct_recovery` | 1 | 1 | 356.6 / 389.8 | 338.8 / 344.2 |
| `recover_owned` | 1 | 1 | 363.1 / 396.8 | 345.1 / 350.5 |
| `runtime_init` | 1 | 1 | 720.1 / 751.9 | 369.2 / 373.4 |
| `timeline_page` | 2 | 2 | 2.7 / 2.8 | 1.9 / 2.0 |
| `validate_head` | 1 | 1 | 356.4 / 389.5 | 338.5 / 343.9 |
| `verify_lineage` | 1 | 0 | 0.0 / 0.0 | 0.0 / 0.0 |
| `resume_surface_rows` | 0 | 0 | — | — |
| `resume_canonical_decoded` | 0 | 0 | — | — |
| `resume_bootstrap_rows` | 0 | 0 | — | — |
| `lineage_messages` | 0 | 0 | — | — |
| `parent_reads` | 0 | 0 | — | — |
| `frozen_inputs` | 0 | 0 | — | — |
| `reconstructions` | 0 | 0 | — | — |
| `statements` | 3255 | 2841–2866 | — | — |
| `open_attempts` | 8 | 8–9 | — | — |

The scopes are nested. Times include inner work and may overlap.

## Checking a result

The JSON Lines files keep one entry per phase, timings of individual
browser RPCs and counters for the entire App Server. Conversation names
are local to each file. The `browseSide` field identifies the revised
server. The driver records a response digest or an error before moving
on. A failed read is never a content match.

Run this check from the repository root. It verifies matching content,
counts server refusals, checks that both sides dispatched one turn per
model action and recomputes the cold interaction medians. Change the file
pattern to `control.jsonl` or `current.jsonl` to inspect either single pair.

```bash
python3 - <<'PY'
from pathlib import Path
from statistics import median
import json

directory = Path('benchmarks/runtime/session-cost/resume-profile')
for path in sorted(directory.glob('pairs*.jsonl')):
    rows = list(map(json.loads, path.read_text().splitlines()))
    revised = int(next(r['browseSide'] for r in rows if 'browseSide' in r))
    before, after = [
        {r['phase']: r for r in rows if r.get('side') == side}
        for side in (1 - revised, revised)
    ]
    assert not any(r.get('error') for r in after.values())
    matched = refused = 0
    for phase, r in after.items():
        if 'digest' not in r:
            continue
        old = before[phase]
        if old.get('error') == 'observation_unavailable':
            refused += 1
            continue
        assert all(old.get(k) == r.get(k) for k in ('digest', 'bytes', 'parts')), phase
        matched += 1
    assert matched + refused == 24
    print(path.name, matched, 'matched,', refused, 'refused')
    for run in (before, after):
        actions = [r for r in run.values() if 'providerMs' in r]
        assert len(actions) == 8
        assert all(r['providerRequests'] == r['turnStartCount'] == 1 for r in actions)
        cold = [r for k, r in run.items() if 'interactiveMs' in r and not k.endswith('-warm')]
        assert len(cold) == 10
        print('  median ms, including crash recovery', median(r['interactiveMs'] for r in cold))
PY
```
