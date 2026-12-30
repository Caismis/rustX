# watch (#757): fault and discovery patches

Case row: `watch`, affected `928fbc1d0`, reference `17d5a2e6e`, owners `execution,root`.
The fault span covers two fix commits on `crates/execution-client/src/watch/config.rs`
(`928fbc1d0..17d5a2e6e` touches the file only in these):

- `7f88f36f9` fix(client): recheck recursive coverage after arming the parent watch
- `17d5a2e6e` fix(client): notify subscribers when a watch promotion discovers the target

Facts checked at PORT `4866c45d9` and BASE `6f193671d`:
- PORT pre-test section == `17d5a2e6e` pre-test section == BASE pre-test section.
- PORT test section == `17d5a2e6e` test section plus `    mod histories;` (added by `f6cbade13`).
- BASE config.rs == `17d5a2e6e` config.rs. `watch/config/tests/histories.rs` does not exist at BASE.

## watch.fault.patch
sha256 `e26684ab4304333b1852fa377e0f5dcaf3b4ede1e94c9eb1fb9e9763352348e9`

Replaces the pre-test section (before `\n#[cfg(test)]\nmod tests {`) with the `928fbc1d0` one and
keeps PORT's test section, as in `watch/run.py`. 3 hunks in `collect_subscriber_changes` /
`apply_watch_transitions`. After applying, the pre-test section equals `928fbc1d0` byte for byte.

## watch.discovery.patch
sha256 `117dbb8b369fc771ab9c48542683dc2ab1c976b64be95f9053ec57d033000812`

Restores the `928fbc1d0` test section, keeping `mod histories;`. Removed or restored IDs
(binary `rustx-execution-client`):

| ID | Action | Derives from |
| --- | --- | --- |
| `watch::config::tests::replacement_before_fallback_registration_restores_recursive_coverage` | removed | `7f88f36f9` regression |
| `watch::config::tests::target_created_while_arming_its_parent_wakes_the_subscriber` | removed | `17d5a2e6e` regression |
| `watch::config::tests::real_native_watcher_handles_in_place_directory_replacement_and_atomic_file_saves` | restored to pre-fix assertions | `7f88f36f9` tightened it: `wait_for_change` requires a change under `.agents/skills/new-skill` and forbids `resync_required`; the old form accepts `resync_required \|\| change under .agents/skills`. Restoring the old form withholds an expectation the fix updated. |

Helpers restored with them so nothing is left unused (CI runs
`cargo clippy --workspace --all-targets [--all-features] -- -D warnings`, ci.yml:267,270):
`before_watch` field/hook and `WatchHook` reverted to `UnwatchHook`; `wait_for_change` reverted to
`wait_until_ready`. No `#[allow(dead_code)]` needed. The `use` block of `mod tests` is unchanged,
so `tests/histories.rs` (`use super::*`) still resolves.

Kept: `watch::config::tests::histories::shared_watch_histories_deliver_only_to_live_subscribers`
(v2 L3 generator, not a copy of a fix assertion). No later equivalents of the removed assertions
exist at PORT (only `f6cbade13` touched the file after the fix).

## Apply checks (scratch, `git apply --check` outside any repo)
- PORT (`git archive 4866c45d9`): fault OK, discovery OK, fault then discovery OK. Result: body ==
  `928fbc1d0` body, tests == `928fbc1d0` tests + `mod histories;`.
- Base arm (config.rs from BASE via `ci_experiment.baseline()`; histories.rs absent there): fault OK,
  discovery OK (hunks 9-10 at offset -2), combined OK. Result equals `928fbc1d0` config.rs exactly.

## Scoring note

The fault reverts both fixes, but qualification reproduced only the `7f88f36f9` defect. The
`17d5a2e6e` promotion wake was never reproduced on its own. `aggregate.py` therefore lists each
watch arm's fault-only failures separately with this note, so a detection that comes only from the
promotion-wake half stays visible.

## Unresolved leakage / doubts
- `qualification.md:129` ("Withhold the replacement boundary regression and its old expectation")
  concerns the feed case, not watch. The watch withholding follows from the replay rules alone.
- `histories.rs` `Replace` replaces `.agents/skills` in place with a direct `RenameMode::To` event;
  it does not exercise fallback promotion, so it probably does not detect the fault. Not verified (no build).
- `missing_root_watches_nearest_ancestor_and_promotes_as_components_appear` predates the fix and
  passed at `928fbc1d0`; it covers promotion but not the arming race. Not leakage.
- No compile run (disk constraint). The restored test section is exactly what compiled at `928fbc1d0`.
