# mcp (#690) discovery patch

Case: public.tsv row `690 mcp high root`, affected `9b57644a5`, reference `010491e12`.
Fault: `test-support/study/runtime/690.patch` (acquire discards the result of a failed retiring close instead of `close_retired(&mut state).await?`).

Both patches touch only `src/tools/mcp/connection/catalog_tests.rs` and restore no assertions.

| File | Applies to | sha256 |
| --- | --- | --- |
| `mcp.discovery.patch` | combined arm | `27c62e8228294e0168f3c109a6be3a65bf98b2005bd1f5e9a6269d7b6c53b470` |
| `mcp.discovery.base.patch` | base arm, which lacks the v2 property | `392f57060dce7d40ff1a1b7cbaa99fa6e32cf10756d3b677eb9f12e7c31d781e` |

The base-arm patch removes the two tests below. The combined-arm patch removes the same two tests and
also withholds the `FailRetirement` step of the v2 property, as described under the later equivalents.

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

`tools::mcp::connection::catalog_tests::connection_lifecycle_preserves_freshness_and_settlement`
(v2 proptest added by `f6cbade13`, PORT lines 428-528, combined arm only) keeps its name but loses its
`FailRetirement` step on the combined arm. That step re-checked the withheld contract with the removed
tests' own assertions: the `select!` with `panic!("replacement crossed a pending close")` against a
failing parked close, `McpError::PhysicalSettlement` on the next operation, and one drain failure
carrying the diagnostic. The patch removes the `FailRetirement` variant, its `1 =>` strategy arm,
the `failure` variable, the `_ if failure.is_some()` branch and the failure check after `close()`,
which now expects no failures. `Read`, `FailListing`, `Invalidate` and `Retire` stay, and `Retire`
still parks a succeeding close.

No other later equivalent needed removal. Searched PORT `src/` and `tests/` for `CloseProbe`,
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

- Non-scored references to the removed IDs remain: `test-support/verify_lifecycles.py:52-53`,
  `.agents/skills/verify-mcp-lifecycle/SKILL.md:34`, `docs/verification/comparison.md:45`,
  `test-support/study/runtime/score.py:80`. The FULL lifecycle-witness check would flag the missing
  IDs. Discovery runs exact test IDs, so these are left unchanged.

## Compile check

`cargo test --all-features --locked --no-run --lib -p rustx` on the combined-arm fault tree
`e478fdf9fb39` builds without warnings. On that tree the reduced property passes.

CI clippy uses `-D warnings` (`.github/workflows/ci.yml:235,238`). No helper becomes unused:
`McpError` arrives through `use super::*`. `Arc` and `Ordering` remain in use. `CloseProbe::failing`
is still used in `src/capabilities/coordinator.rs:4782` and `src/local_runtime/launch_tests.rs:1275`.
`CloseProbe::parking_with_failure` is still used in `src/local_runtime/mcp_probe.rs:1880`. None of these files is restored by `baseline()`. No `#[allow(dead_code)]` is needed.

## Apply checks

`cells.py plan --cases mcp --modes discovery` builds all four cells, which applies each patch to its
arm and confirms that the fault survives the withholding.
