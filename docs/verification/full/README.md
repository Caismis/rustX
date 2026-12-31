# FULL comparison for #757

**Merge hold.** The [review](https://github.com/Caismis/rustX/pull/760#issuecomment-8171874188) requires a new benchmark and reliability work. These are exploratory v1 measurements. No successful A/C comparison exists. Neither developer wait nor compute has a defensible baseline estimate. The observed failures do not estimate a population flake rate.

[Baseline repairs and reproductions](baseline.md) · [Attempt links and paired differences](summary.json) · [Job graph, steps and Cargo evidence](attempts.json.gz) · [Executed inventories](checks.json.gz)

## Outcomes

Sixteen dispatches completed. Four passed. Twelve failed, including one invalid baseline checkout, a second B warm dispatch and three B runner failures. The two completed blocks include two cold and two warm dispatches per arm. Only B ran in the third block. We stopped scheduling v1 after the review identified a confounded baseline and a dependency that blocks downstream checks. Every workflow was a fresh first attempt.

| Arm | Block 1 cold / warm | Block 2 cold / warm | Block 3 cold / warm |
|---|---|---|---|
| A | Python package save returned EAGAIN / Fleet composer race | MCP permissions navigation timeout / chat operation rejected | Not run |
| B | Passed / agent settlement failed, then MCP permissions navigation timed out | Runner disconnected / passed | Runner shut down / runner disconnected |
| C | Passed / configuration watcher timeout | Passed / configuration watcher timeout and workspace picker failure | Not run |

The preliminary A checkout (block 0) left reports referring to removed test files. The link check caught 49 invalid links. Restoring the baseline reports fixed that setup error. A also restored an older Fleet test that left the composer before it was ready. Its failure confounds comparisons with B and C. Both MCP timeouts showed the same discard dialog. Delaying the response after the write reproduced it twice. The upstream check for `aria-busy=false` passed twice under that delay. The revised generator keeps the Fleet and MCP fixes identical in all arms. The archived runs predate that change.

Two runner disconnects left no retrievable log for [B2 cold](https://github.com/Caismis/rustX/actions/runs/52393208955/job/162062923430) and [B3 warm](https://github.com/Caismis/rustX/actions/runs/52427860688/job/162179953835). Their job timestamps remain available. Failed durations include early exits and skipped work. Never count them as the cost of a passing run.

## What changed on the critical path

The only successful matched pair was [B1 cold](https://github.com/Caismis/rustX/actions/runs/52307980657/attempts/1) and [C1 cold](https://github.com/Caismis/rustX/actions/runs/52363642495/attempts/1). Wall time fell from 3,624 to 2,615 seconds and compute from 406.117 to 300.517 runner minutes. The arrays match across 5,820 contracts, 827 boundaries, 2,077 member checks, 911 browser passes and three skips, 144 witnesses, eight trace comparisons, three Loom checks, 27 paired models and 14 Fleet scenarios. These data cannot support a tail estimate or a claim about later revisions.

B1's contracts producer spent 2,081 seconds on Cargo test and 585 seconds building three helpers. A separate boundary producer spent 1,639 and 454 seconds on the same command categories. Trace preparation invoked six more Cargo commands. C1 used one root receipt, and Cargo marked both the library test and contracts target fresh in the final invocation. The member producer reused both supervisors. Trace replay needed no Cargo build. The trace job took 52 seconds, including nine seconds each for download and restoration. Its first shard started in the same second. Across all jobs the paired upload, download, packaging, restoration and cache step totals were 34/191/56/139/121 seconds in B and 28/132/49/139/142 in C. Concurrent step times do not add to developer wait. B also had 1,622 summed seconds of queue time versus C's 225. The slowest B queue was a browser shard. Hardware and queue differences limit causal attribution.

In both successful C runs the chain went from planning through members, the slowest contracts shard, coverage and verdict. Member completion held up the six shards and traces for 710 and 855 seconds after root completion. Trace finished 675 and 390 seconds before the final prerequisite. Loom and Verus each finished over 1,500 seconds early. In both warm C runs a failed member test prevented both shard groups and traces from starting. The coverage jobs and verdict rejected the incomplete evidence. The revised workflow separates artifact production, member tests and doctests. All six shards and trace replay depend only on the two builds and the verification plan.

Both warm C runs hit the dedicated Loom and Verus keys. Loom reported 617 compilation lines cold and 19 warm. Verus reported 156 cold and one warm. Each warm run still ran three Loom tests and verified the proof targets. These job-level observations survive the failed overall verdicts.

## Method

The experiment measures elapsed time to a FULL verdict and the runner time charged by each job. Only the complete PR workflow can satisfy `Merge verification`. All comparison branches accept `workflow_dispatch` only and call the same verdict logic under the name `Experimental verdict`.

## Archived v1 arms

All three arms share the production revision, manifests and lockfiles of [0802e2324](https://github.com/Caismis/rustX/commit/0802e2324eb0f6ac6b5df706073d13fb392e617c). A restores the checks from [32626e8ef](https://github.com/Caismis/rustX/commit/32626e8efa20f8d1719b22b56aa52b41cdf11f7c), including test modules embedded in production files. It retains the expanded revision's quality timeout because all three arms compile the optional proof dependency under all features. B uses the full expanded checks before reuse. C uses [bb1a5443f](https://github.com/Caismis/rustX/commit/bb1a5443f5310aa65e7fd502b2b1124199cdccf5). C changes build scheduling, binary reuse, shard weights and caches together. B to C estimates their combined effect. A to C measures the net effect of expanding verification and optimizing it.

The generator selects a permutation per block with Python `Random(757)`. Block 1 runs B, A, C. Block 2 runs A, B, C. Block 3 started with B. We suspended A and C after the review. We added the third block after both warm dispatches of B in the first block failed on different tests. Run each arm twice consecutively, cold then warm, and finish one workflow before dispatching the next. Each arm uses the same Linux runner class, workflow input and account concurrency limit. The first run can save caches for the second. Each arm and block has a fresh Rust cache namespace. The Loom and Verus keys include the experiment workflow digest. Cold and warm describe Rust build caches. Common inputs such as the pinned OCCT SDK and uv package caches can be shared. Inspect actual hits before interpreting the results.

The first B warm run also exposed a cache mismatch before C was dispatched. The contracts and member jobs shared a key prefix but had different environment hashes. Only contracts could save its dependencies. We changed C to save a separate member key and to allow three Cargo workers for the doctest and discovery steps. The original C branches at `c2c294bac` received no dispatches. The measured C branches have a `-members` suffix.

## Archived comparison commands

These commands describe the three-arm study at `29a02ed89`. Use that checkout to inspect its results. For the current A/C workflow, see [Compare current FULL costs](../../../test-support/study/README.md#compare-current-full-costs). The final cost study waits for the verification suite to freeze.

For the original three-arm setup use the generator at `1227182ba`. The generator at `29a02ed89` requires the [shared baseline](https://github.com/Caismis/rustX/commit/6f193671deea43714baa1dfd18e7db1ef6e2543a) and [search integration](https://github.com/Caismis/rustX/commit/7d35c999eb1da94c9ab6012c8823935a769867e4) as ancestors. It computes their shared tree with `git merge-tree --write-tree` before restoring the original checks. This keeps the search schema, protocol v107 and provider fixtures aligned. All arms also use the same workspace scan after runtime shutdown. Use the same optimized revision for all arms. It starts each worktree there, restores the original suite for A or the previous execution workflow for B, and rejects any changes to the shared regression fixtures. The [Gate 0 addendum](https://github.com/Caismis/rustX/issues/757#issuecomment-8172154394) calls for randomized A/C pairs. B is available separately for an additional isolation check. Each new block isolates the Rust and OCCT caches.

All three arms use the same cached Python catalog, MCP cancellation and search index fixtures. B and C run the same lifecycle checks. The [manual Verus workflow](https://github.com/Caismis/rustX/blob/29a02ed89c19291c2fb6ace1846ca9c338c0f6f2/.github/workflows/verus.yml) ran outside the timed comparison. Earlier runs included Verus in B and C. Keep those results separate.

Generate a disposable checkout with a full Git history. Wait for the [review prerequisites](https://github.com/Caismis/rustX/issues/757#issuecomment-8171864975) before dispatching a comparison.

```sh
series=local757example
pair=1
arm=C
work=$(mktemp -d)/checkout
python3 -B test-support/ci_experiment.py "$arm" "$pair" "$work" \
  --series "$series" --optimized "$(git rev-parse HEAD)"
ref="experiment/$series-$pair-$(printf '%s' "$arm" | tr ABC abc)"
git -C "$work" diff --cached --check
git -C "$work" commit -m "ci(experiment): isolate FULL $arm for block $pair"
git -C "$work" push origin "HEAD:refs/heads/$ref"
gh workflow run ci.yml --ref "$ref" -f installed_macos=false
```

Repeat only the last command after the cold run completes. Preserve failures and cancellations. A replacement must be a fresh full dispatch. Record the prior failure separately. A partial retry can inherit successful jobs from its first attempt.

## Inspect evidence

`attempts.json.gz` contains each attempt with job and step timestamps, job IDs, dependencies, queue delays, cache messages, Cargo commands, compilation counts and uploaded artifact sizes. `checks.json.gz` stores sorted check lists once per SHA-256. References use the length and digest of the compact JSON array, with ASCII escapes. Run the offline comparison with Python 3.11 or later.

```sh
python3 -B test-support/ci_summary.py docs/verification/full/attempts.json.gz \
  | diff - docs/verification/full/summary.json
```

To collect a new run, set `run` to its Actions ID and `work` to its exact experiment checkout. The timing reader uses PyYAML. Retrieve the attempt and all job pages for that attempt. The current workflows fit on one page. The reader rejects truncated lists.

```sh
out=$(mktemp -d)
api="repos/Caismis/rustX/actions"
gh api "$api/runs/$run/attempts/1" > "$out/run.json"
gh api "$api/runs/$run/attempts/1/jobs?per_page=100" > "$out/jobs.json"
for job in $(jq -r '.jobs[] | select(.conclusion != "skipped") | .id' "$out/jobs.json"); do
  mkdir -p "$out/$job"
  gh api "$api/jobs/$job/logs" > "$out/$job/logs"
done
python3 -B test-support/ci_timing.py "$out/run.json" "$out/jobs.json" \
  "$work/.github/workflows/ci.yml" --logs "$out" > "$out/timing.json"
```

For successful B and C first attempts in the same block and cache condition, run `python3 -B test-support/ci_inventory.py "$b_run" "$c_run"`. This needs the original logs and artifacts before GitHub expires them. It compares Rust harness owners and exact names, browser IDs and skip status, lifecycle witnesses, models, Fleet scenarios, Loom schedules, trace matches, negative controls and the provider test count. The remaining jobs are compared by successful job name. Counts and job names cannot establish individual assertion identity. Use the source diff to check unchanged commands.

## Interpreting the clocks

Follow the latest completed prerequisite backwards from the verdict. The wall clock starts at workflow creation and ends at verdict completion. It includes the gaps between jobs. `queue_s` measures creation to start of one job. The sum across jobs can include simultaneous waits. `creation_delay_s` starts when the last prerequisite finishes. `spare_s` measures how early a job finished relative to the last verdict prerequisite. A positive value alone cannot rule out indirect delay through a downstream job or a shared runner pool.

Compute sums the start to completion times of the actual jobs, excluding skips and copied executions. Artifact and cache subtotals count separately named steps. A step combining preparation with compression includes both. Nested actions and other work inside an unnamed step remain in its enclosing job. All overhead is already included in job totals. Compilation counts use Cargo's `Compiling` lines. A single package may have several feature graphs, so those counts alone cannot identify duplicate binaries.
