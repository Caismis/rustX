# Stage 1 discovery results

Stage 1 asked whether the combined arm finds the 11 cases with their fix-derived checks withheld. Gain needs the combined arm to detect a case that the base arm misses. A detection needs two clean passes and two fault failures with the same failed IDs.

The runs were staged to stop early. Each case first ran its combined fault cell. When that run had no test failure, the combined arm could not detect the case, so its other cells were not run. When it failed, the clean control and the base arm ran next. Repetition 2 ran only where repetition 1 left a possible gain or a conflict. [The aggregator output](stage1-runs.md) lists every scored run with its link, wall time, runner minutes and failed IDs.

| Case | Owners | Combined fault | Combined clean | Base fault | Base clean | Result |
| --- | --- | --- | --- | --- | --- | --- |
| lock | root | no failure | pass | no failure | 1 unrelated failure | neither arm detects |
| reconcile | root | no failure | not run | not run | not run | combined does not detect |
| mcp | root | no failure | not run | not run | not run | combined does not detect |
| goal | root, durable | no failure | not run | not run | not run | combined does not detect |
| watch | execution, root | no failure | not run | not run | not run | combined does not detect |
| feed | web | no failure | not run | not run | not run | combined does not detect |
| compaction | root | rep 1: 1 failure, rep 2: none | rep 1 pass, rep 2: 1 failure | 1 and 3 failures, different IDs | pass, pass | neither arm detects |
| deletion | web | rep 1: 1 failure, rep 2: none | pass, pass | no failure, twice | pass, pass | neither arm detects |
| projection | web | 21 failures | pass | the same 21 failures | pass | both arms fail alike at rep 1 |
| gesture | web | 1 failure | pass | 3 failures, including the combined one | pass | both arms fail alike at rep 1 |
| execution | root, execution | 2 failures | pass | 1 of the same failures | evidence incomplete | both arms fail on the shared test at rep 1 |

No case shows a discovery gain. Six cases are not found by the combined arm at all. Compaction and deletion failed once and did not reproduce, so their single failures are not detections. In projection, gesture and execution the base arm already fails on the same tests, so a second repetition could confirm detection but not a gain.

The 37 scored runs took 1,423 wall minutes and 4,297 runner minutes in total. Four earlier `lock` runs, broken by the first generator, and three runs on trees replaced afterwards (`deletion`, `goal` and `mcp` combined fault) are excluded. Their replacements are scored.

Limits:

- The two execution base runs report `infrastructure` because the base-arm tree uploads no member evidence. Their root evidence is complete, and the base fault run shows the shared root failure. The member part of that arm is unscored.
- The `watch` fault also reverts the promotion wake from `17d5a2e6e`, which qualification did not reproduce on its own. The combined fault run had no failure, so this does not change the result.
- The `goal`, `mcp`, `execution`, `watch` and `feed` discovery patches were drafted for this scoring and reviewed once. Their notes are in [drafts](drafts).
