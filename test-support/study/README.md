# Public comparison for #757

This directory preserves the [selection rules](cohort.md), [command plan](commands.md), [case manifest](cases.tsv), [first-parent join](history.tsv), and [published results](results/history.json). The [first cost study](results/costs.json) and [later rerun](results/costs-4dbc01445.json) measured different FULL selections. Neither describes the current workflow.

## Verify the published evidence

The [checksum manifest](results/SHA256SUMS) covers the original scripts and documentation as well as the data. Use a detached checkout of `29a02ed89` for the complete offline audit. It requires Python 3.12 with assertions enabled, Git history, GNU tar, and `sha256sum`.

```sh
archive=$(mktemp -d)/study
git worktree add --detach "$archive" 29a02ed89
(cd "$archive/test-support/study" && sha256sum -c SHA256SUMS && sha256sum -c results/SHA256SUMS)
(cd "$archive" && python3 -B test-support/study/verify.py)
```

The audit rebuilds the [client](client/README.md), [runtime](runtime/README.md), and [durable](durable/README.md) summaries from saved logs. It also checks the [source revisions](results/scope.json), [omissions](results/omissions.json), and both cost studies.

## Run the full comparison

Use the [original runners and instructions at `29a02ed89`](https://github.com/Caismis/rustX/blob/29a02ed89c19291c2fb6ace1846ca9c338c0f6f2/test-support/study/README.md#run-the-full-comparison) in a separate checkout. Those runners include the retired proof and fixed trace comparisons. Fresh runs overwrite files in the checkout.

To reproduce the archived three-arm CI summary, use the [FULL instructions at `29a02ed89`](https://github.com/Caismis/rustX/blob/29a02ed89c19291c2fb6ace1846ca9c338c0f6f2/docs/verification/full/README.md#inspect-evidence) in that checkout.

## Compare current FULL costs

Generate arms `A` and `C` with [ci_experiment.py](../ci_experiment.py). Use [ci_inventory.py](../ci_inventory.py) from the optimized checkout to compare successful first attempts in the same pair. Arm C adds member witnesses, Fleet scenarios, and Loom schedules. The inventory reports differences between the suites. [ci_summary.py](../ci_summary.py) pairs elapsed time and runner minutes separately for cold and warm runs.
