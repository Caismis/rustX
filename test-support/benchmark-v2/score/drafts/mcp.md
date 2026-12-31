# mcp (#690) discovery patch

Case: public.tsv row `690 mcp high root`, affected `9b57644a5`, reference `010491e12`.
Fault: `test-support/study/runtime/690.patch` (acquire discards the result of a failed retiring close instead of `close_retired(&mut state).await?`).

Both patches change `src/tools/mcp/connection/catalog_tests.rs` and `test-support/verify_lifecycles.py` and restore no assertions.

| File | Applies to | sha256 |
| --- | --- | --- |
| `mcp.discovery.patch` | combined arm | `ff13f2762920c71ebf7f04fe8ffeb771caed51d0d4b0976b10993e2b18831e6c` |
| `mcp.discovery.base.patch` | base arm, which lacks the v2 property | `33f8b66ca6c20830cb8a653908159df36344314cbfbd37faa4b641895e36487d` |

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

## Withheld registry entries

Both patches drop the two removed tests from the `McpLifecycle` witnesses in `test-support/verify_lifecycles.py`. The `Boundary suites coverage` job runs `verify_lifecycles.py --inventories`, which requires each witness exactly once in the shard inventories, so it failed on both sides while the tests were withheld. The ten other `McpLifecycle` witnesses stay. No `mutations.json` or trace case names the tests.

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

- Non-scored references to the removed IDs remain in `.agents/skills/verify-mcp-lifecycle/SKILL.md:34`,
  `docs/verification/comparison.md:45` and `test-support/study/runtime/score.py:80`. No check reads them.

## Compile check

`cargo test --all-features --locked --no-run --lib -p rustx` on the combined-arm fault tree
`e478fdf9fb39` builds without warnings. That tree predates the witness change, which touches no Rust source. On that tree the reduced property passes.

CI clippy uses `-D warnings` (`.github/workflows/ci.yml:235,238`). No helper becomes unused:
`McpError` arrives through `use super::*`. `Arc` and `Ordering` remain in use. `CloseProbe::failing`
is still used in `src/capabilities/coordinator.rs:4782` and `src/local_runtime/launch_tests.rs:1275`.
`CloseProbe::parking_with_failure` is still used in `src/local_runtime/mcp_probe.rs:1880`. None of these files is restored by `baseline()`. No `#[allow(dead_code)]` is needed.

## Apply checks

`cells.py plan --cases mcp --modes discovery` builds all four cells, which applies each patch to its
arm and confirms that the fault survives the withholding.
