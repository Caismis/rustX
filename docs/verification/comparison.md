# Comparative study for [#757](https://github.com/Caismis/rustX/issues/757)

The historical comparison found no additional detection on the scored public families. Keeping a regression mattered much more here than adding another check. When both suites lost the assertions derived from each fix, neither could distinguish the corresponding defect on any scorable family. A separate targeted mutation exposed a gap in the original Goal checks.

[Case manifest](../../test-support/study/cases.tsv) · [Screening and exclusions](../../test-support/study/cohort.md) · [First-parent join](../../test-support/study/history.tsv) · [Replay commands](../../test-support/study/README.md) · [Per-family results and check IDs](../../test-support/study/results/history.json) · [Input hashes](../../test-support/study/results/scope.json)

The [v2 registration](../../test-support/benchmark-v2/README.md) fixes the candidate revisions and full owner selections before scoring. The original focused comparisons below stay separate.

The later [hosted FULL experiment](full/README.md) compares scheduling and execution on frozen inputs. It provides no additional discovery families. The [Benchmark v2 review](https://github.com/Caismis/rustX/issues/757#issuecomment-8171864975) identifies missing strata and requires broader owner suites before drawing conclusions about L3 effectiveness.

## The first public cohort

The scan started at `c23cfb6153eb39eb8e20c12f56977f9170661dad`. Joining first-parent commits to merged PRs by merge SHA gave 346 matches and five unmatched commits. We kept all 351 rows. For example, the subject of `2db0d28b2` points to issue 460 and the merge belongs to PR 472. The issue designated 20 PRs for screening. We attempted all eight priority families. The [case table](../../test-support/study/cases.tsv) records why #82, #116, #160, #165, #169, #472, #638, #692 and #742 stayed outside the first replay. Three earlier public controls remain separate. The fixes inside #519 (`1d36f6973`) and #568 (`98678e819`) have no demonstrated escape to main and contribute no observations.

The [original publication](https://github.com/Caismis/rustX/commit/c9dbe5b3d3868f5544aec4a62d8ab2c300f57522) preceded scoring. The manifest SHA-256 is `7f9cfacd766ceb062923fee75d74cfec1db66d277e057b825c74578be62d8de6`. All nine frozen files survive at `614a979c0`. No family was replaced. The original combined revision `df613417c` preceded #754. The replay uses `da5a43e83` on `32626e8ef`. Revision `6fc9eaf12` changed two settings tests. We reran the settings file and both browser selections, including disk state after a confirmed reset and reload. Revision `62c978603` also made the Fleet test wait for roster refresh. Its nine tests passed, including the scenario reproduced with delayed refresh. [Scope verification](../../test-support/study/scope.py) checks the remaining production, dependency, test and CI files against the measured revision.

### Historical witnesses and ports

Each witness runs separately from scoring. A parent must show the violation and the fix must pass. On common production, both suites receive the same clean and faulty versions. Retention keeps the regressions. Discovery removes the fix-derived assertions, expectations and equivalent checks identified in the lane plans, restoring applicable older checks. Public fixtures can still leak knowledge of the fix. These experiments cannot establish independent discovery or reconstruct past CI.

| Family | Failing parent → actual fix | Violation and nearby control | Withheld from discovery |
| --- | --- | --- | --- |
| #658 Web | `8e07ae251` → `8092a9e80` | Retry hits control capacity with two detaches. One detach works. | Initialization retry regression |
| #690 MCP | `9b57644a5` → `010491e12` | Failed close permits a second handshake or loses drain ownership. Check the original connection count. | Failed retirement and cancelled reconnect tests |
| #158 subagent | `1bca005aa` → `d78183e4a` | Child journal loses the winning cancellation reason. Keep parent and terminal count checks. | Child provenance assertions, restoring the previous projection |
| #366 Goal | `6487224c5` → `a775e7094` | An interrupted adopted round leaves the matching Goal active. An edited Goal must remain active and neither gets a refund. | Fix-dependent interrupt, recovery and trace expectations |
| #671 trajectory | `49e3e481b` → `9b451f772` | Immutable bytes expire after mutation. A stale pending selection must still fail. | Durable content regression and copies |
| #672 plugin | `1a0b148fa` → `49e3e481b` | A new Session still loads a disabled plugin. The earlier Session loaded it while enabled. | Disabled-plugin admission regression |
| #718 execution | `765c11f76` → `5f22d6118` | The next read fails with `NotConnected`. Check the resumed context and absence of a replay. | Four recovery checks replaced by the original connection retirement check |
| #682 watch | `65d6b4781` → `dd1031a9b` | Failed registration loses resync or another subscriber's coverage. Preserve its existing descendant watch. | Six rollback regressions and the new coverage field |

The #158 merge `5ccc1bf24` also carries a protocol update. The [runtime receipts](../../test-support/study/runtime/README.md) distinguish its actual fix, the merge and their shared first parent. Runtime and [clients](../../test-support/study/client/README.md) port the fault and selected checks to `c23cfb615`. The #718 browser deadline is separate from session recovery. [Durable checks](../../test-support/study/durable/README.md) run on `da5a43e83` with the older tests adapted to the supported API. The former Goal toggle and three deleted membership checks receive no coverage credit. After #754 the durable ports and client comparisons ran again. Runtime input reconstruction found identical sources, selectors, dependencies and settings for the existing observations.

The #366 screening row describes a risk to a newer Goal. The [frozen durable plan](../../test-support/study/durable/plan.md) distinguishes the observed fault from that control. Only the matching Goal failed to pause. The newer Goal stayed active on both sides. We counted this as one defect.

The historical #672 schedule is intermittent. The original parent loaded the disabled plugin. In ten additional trials on the same binary the parent did so once and the fix passed ten times. We retained every trial. The two scored port repetitions still require two matching violations. For #671 the pending control checks rejection only. The error changed from `ReadCutExpired` to `InvalidRequest`.

### Scoring

Each lane shuffled paired order with seed 757, used two repetitions and limited focused commands to 1,200 seconds. A detection requires passing clean checks and matching failures on both faulty runs. A miss requires completed applicable checks. A records a shared detection, B a loss, C a gain and D a shared miss. Retention is A/(A+B). Detection is (A+C)/(A+B+C+D) for the combined arm and (A+B)/(A+B+C+D) for the baseline. The [machine-readable comparison](../../test-support/study/results/history.json) lists both sets of failing IDs and every loss.

| Family | Retention | Discovery | Detecting check or behavior in retention |
| --- | --- | --- | --- |
| #658 | A | D | `keeps initialization retry available while multiple Sessions detach` |
| #690 | A | D | `failed_retirement_blocks_replacement_and_survives_drain` |
| #158 | A | D | `cancellation_and_drain_have_exactly_one_winning_cause` and `parent_runtime_drain_during_child_retry_backoff_reaches_quiescence` |
| #366 | A | D | Process-death recovery after adoption, also rejected by GoalLifecycle at step six |
| #671 | A | D | `durable_trace_reads_survive_cache_replacement_and_mutation_advance` |
| #672 | A | D | New Session after workspace disable |
| #718 | A | D | Expired page, metadata budget, resume deadline and cancellation checks |
| #682 | A | Unscored | Both partial-registration rollback tests |

| Mode | Attempted | Scorable | A | B | C | D | Retention | Baseline detection | Combined detection | Paired difference, 95% interval |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Retention | 8 | 8 | 8 | 0 | 0 | 0 | 8/8 | 8/8 | 8/8 | 0 [0, 0] |
| Discovery | 8 | 7 | 0 | 0 | 0 | 7 | Unavailable | 0/7 | 0/7 | 0 [0, 0] |

We resampled whole scorable families with replacement 10,000 times using seed 757. Every observed pair has the same result in both arms, so every resample gives the same zero difference. This interval describes only the observed families. It cannot rule out a loss or gain on other defects. The seven high-severity families and one medium-severity family all retained their original detections. There were no losses to review. The baseline detected no discovery cases, leaving the retention denominator empty.

The #682 combined faulty discovery selection failed once with an `AGENTS.md` batch and passed once. Neither result establishes the rollback violation. [Diagnostic runs](../../test-support/study/runtime/README.md#why-682-conflicted) reproduce two distinct problems. Duplicate rename callbacks can satisfy two waits with one save. Separately, replacement can finish before the fallback parent watch starts. A [Linux watch snapshot](../../test-support/study/runtime/watch_gap.json) showed no recursive watch on the replacement. The controlled replay explains a possible schedule for the readiness timeout. The original traces lack kernel state. These findings leave the original conflict unscored and runtime behavior unchanged.

## Public controls and synthetic mutations

The [#646 SQLite replay](../../test-support/study/results/checkpoint.json) compares `549f72d7f` with `f4f9f4b80`. The independent witness lost the body at 15,500 bytes and retained it at 13,000. With regression checks, both suites detected 36 of 122 sizes twice. At 29 sizes the display and blocks frontier were missing. At seven the prepared head lost the row. Both suites passed twice on the fix. Withholding the two regression tests produced two misses. This is one historical control. An earlier build mixed incompatible private prepared-transcript helpers and earned no credit.

| Earlier public injection | Baseline | Combined | Evidence |
| --- | --- | --- | --- |
| #646 skip second capture | Inconclusive | Inconclusive | Another path retained access to the body. The old test needed a wire integer decoder correction. |
| #652 default response start of 30 seconds | Detected | Detected | `minimal_configuration_parses` expects 300 seconds |
| #653 dropped SSE heartbeat | Detected | Detected | `comments_do_not_dispatch_or_change_pending_event_data` expects a comment |

The [calibration records](../../test-support/study/results/calibration.json) separate the original and reviewed checks. The full root build exceeded the command limit during compilation. The focused rerun kept the two selected files intact. The original `header` failure was a decoder error. The later `frontier` mutation changed the unloaded count from zero to one and both suites caught it. It stays outside the first sample.

| Targeted mutation | Baseline | Combined | Detecting check |
| --- | --- | --- | --- |
| Drop an incomplete UTF-8 tail | Detected | Detected | EOF replacement and the new replay example |
| Reject an exact response limit | Detected | Detected | `exact_boundary_and_unterminated_frame_are_bounded_before_parsing` |
| Forget earlier chunks | Detected | Detected | `many_small_chunks_share_one_budget_and_release_on_overflow` |
| Reject a Goal limit equal to consumption | Detected | Detected | `budget_edits_preserve_consumption_across_pause_and_resume` and a new boundary example |
| Accept a stale Goal revision | Missed | Detected | `every_mutation_checks_both_parts_of_the_observed_reference` |

For these five targeted cases A=4, B=0, C=1 and D=0. Retention is 4/4 and detection changes from 4/5 to 5/5. The extra detection is a hand-written enumeration of current, foreign and stale references. The latest-schema MCP enumeration did not add a detection in the historical selection. The separate equivalent response refactor passed the earlier owner tests and proof with frozen checks. One V0 example cannot establish coverage of future operations.

## Public contribution experiments

The [omission matrix](../../test-support/study/results/omissions.json) lists the checks that distinguish each matched fault. We continued independent checks after failures and reused identical retained commands within a block. Unique means the complete selection detected the family and the omission missed it. Shared means both detected it. A reverse result would have only the omission detect it. Unmeasured combinations are unavailable. The rows overlap and their gains cannot be summed.

| Omitted contribution | Unique loss within the named selection | Shared detections and misses | Other evidence |
| --- | --- | --- | --- |
| Proptest | None | Image intersection also failed its Verus postcondition | [Independent draws and saved replay](../../test-support/study/results/images.json) both reduce to token limits zero and one. Ten fixed tests pass. |
| fast-check | Synthetic split UTF-8 ID | Duplicate notification and #658 retention shared. #658 discovery missed by both. | [Client inventories](../../test-support/study/client/summary.json), [duplicate control](../../test-support/study/results/duplicate.json) and [mixed cases](../../test-support/study/results/mixed.json) |
| Loom | Split child publication gate | Nineteen signal and cancellation checks pass | `loom_parent_cancel_and_child_grant_share_one_gate` reports a causality violation. Native traces remain selected. |
| Verus | None | Token maximum and exclusive charge boundary also failed the property and native example respectively | [Proof diagnostics](../../test-support/study/results/controls.json) identify the failed postconditions on `intersect` and `charge`. |
| New protocol models and trace comparisons | Deliberately damaged dispatch projection | Native Goal interruption and trace both caught #366 retention | The bad projection failed at step seven on a valid capture. No production model violation follows from that harness control. Earlier models, both special runners, Fleet and native witnesses remain. |
| cargo-fuzz search | Synthetic EOF fault at byte `df` | Corpus and ordinary decoder checks passed | [Scheduled measurements](../../test-support/study/results/fuzz.json) use a fresh corpus per target and repetition. |

The matched selections have no reverse detections. The [matrix](../../test-support/study/results/omissions.json) enumerates missing historical comparisons for each tool. Two rows for the split UTF-8 mutation represent two modes on the same fault. Historical attribution is available for fast-check on #658 and the protocol comparison on #366 retention. The other historical selectors have no corresponding tool-on/tool-off observation. Discovery excludes the #366 trace derived from the fix. The generated client split and damaged projection are controls. Neither increases the escaped-defect count.

The Node omission preserves the same 33 fixed numbers, drops 512 draws and omits one generated delivery test. The browser omission retains the keyboard test at 390 pixels and the confirmed reset, drops generated widths and omits the generated chat test. Vitest retains both fixed feed boundaries. Proptest's saved failure replay uses zero fresh draws and an explicit shrink budget. The image fault remains visible to the proof even when generated inputs are absent.

## Limits on comparison

The [baseline allocation](baseline.md#independent-sample-and-proposed-study-budget) awaits agreement before unblinding. The eight sealed cases remain closed. Independent detection, false confidence, scenario savings, verification churn, AI tokens and V0–V3 completion rates remain unknown. This purposive cohort covers clients, recovery and runtime concurrency. Provider, startup, presentation and other screened groups need separate cohorts. Check [costs](costs.md) for local commands and [assessment](assessment.md) for limits across the module matrix.
