# mcp (#690) discovery patch

Case: public.tsv row `690 mcp high root`, affected `9b57644a5`, reference `010491e12`.
Fault: `test-support/study/runtime/690.patch` (acquire discards the result of a failed retiring close instead of `close_retired(&mut state).await?`).

Patch: `mcp.discovery.patch`
sha256: `392f57060dce7d40ff1a1b7cbaa99fa6e32cf10756d3b677eb9f12e7c31d781e`
Touches only `src/tools/mcp/connection/catalog_tests.rs` (deletes 43 lines, no restored assertions).

## Removed test IDs

- `tools::mcp::connection::catalog_tests::failed_retirement_blocks_replacement_and_survives_drain`
  Added by 010491e12 (`catalog_tests.rs` +378..398 at the fix). Asserts the fix's new
  `close_retired(&mut state).await?` in `acquire_owned` and `physical_failure` recording in
  `close_retired`: one handshake, `McpError::PhysicalSettlement` for replacement and retry,
  one drain diagnostic. PORT line 531, BASE line 429.
- `tools::mcp::connection::catalog_tests::cancelled_reconnect_keeps_the_retiring_generation_for_drain`
  Added by 010491e12 (+400..419). Asserts the fix's `retiring: Option<BoxFuture>` that survives a
  dropped acquire and is reported by `close()`. PORT line 552, BASE line 450.

The fix modified no existing test, so nothing is restored.

## Later equivalents

None found that needed removal. Searched PORT `src/` and `tests/` for `CloseProbe`,
`install_close_probe`, `note_transport_loss`, `PhysicalSettlement(`, `unproven`, `retirement`:
- `note_transport_loss` is `pub(super)` in `src/tools/mcp/runtime.rs:189`, so only `src/tools/mcp`
  tests can drive connection retirement. `src/tools/mcp/resources/tests.rs:428`
  (`live_capability_removal_refuses_resource_dispatch_without_listing_tools`) retires with a
  succeeding close; not the fault contract.
- `src/capabilities/coordinator.rs` `one_failed_mcp_close_never_abandons_a_sibling_runtime`,
  `src/local_runtime/mcp_probe.rs` and `src/capabilities/coordinator/tests/parallel/acquired_catalog.rs`
  use failing close probes on drain/startup cleanup, not on acquire-after-loss. Kept.
- `crates/execution-client/src/mcp.rs:1251` `unproven_close_and_failed_retirement_keep_the_owner`
  is a different crate and production path. Kept.
- `tests/` has no MCP retirement assertions.

## Unresolved leakage

- `tools::mcp::connection::catalog_tests::connection_lifecycle_preserves_freshness_and_settlement`
  (PORT-only v2 proptest, PORT lines 428-528; absent in BASE arm). Not a copy of either removed
  test, so kept per the replay rule. Its `FailRetirement` step (weight 1/10, 24 cases, 1..=8 steps)
  installs `CloseProbe::parking_with_failure`, drops an acquire on `wait_entered`, then any later
  Read/FailListing step expects `Err(McpError::PhysicalSettlement(..))` and an unchanged
  handshake count. Under the fault the next acquire discards the close error and reconnects, so the
  combined arm will likely detect the fault. Its parking-then-dropped-acquire shape resembles
  `cancelled_reconnect_keeps_the_retiring_generation_for_drain`, but the assertions differ.
- Non-scored references to the removed IDs remain: `test-support/verify_lifecycles.py:52-53`,
  `.agents/skills/verify-mcp-lifecycle/SKILL.md:34`, `docs/verification/comparison.md:45`,
  `test-support/study/runtime/score.py:80`. The FULL lifecycle-witness check would flag the missing
  IDs. Discovery runs exact test IDs, so these are left unchanged.

## Compile check (reasoned, no build run)

CI clippy uses `-D warnings` (`.github/workflows/ci.yml:235,238`). No helper becomes unused:
`McpError` arrives through `use super::*`. `Arc` and `Ordering` remain in use. `CloseProbe::failing`
is still used in `src/capabilities/coordinator.rs:4782` and `src/local_runtime/launch_tests.rs:1275`.
`CloseProbe::parking_with_failure` is still used in `src/local_runtime/mcp_probe.rs:1880` and in the
proptest. None of these files is restored by `baseline()`. No `#[allow(dead_code)]` is needed.

## Apply checks

- PORT `4866c45d9` scratch (`scratch/port`): `git apply --check` succeeded.
- Base arm scratch (`scratch/base`, from BASE `6f193671d` because the path is in `baseline()`):
  `git apply --check` succeeded with `Hunk #1 succeeded at 426 (offset -102 lines)` and no fuzz.
