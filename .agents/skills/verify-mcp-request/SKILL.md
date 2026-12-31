---
name: verify-mcp-request
description: Verify Streamable HTTP MCP request dispatch, local ownership release, cancellation races and remote outcome classification in rustX.
---

# Verify MCP request cancellation

After enqueue, cancellation can race a tool that already took effect on the server. A false report of failure could prompt an unsafe retry. Before reporting, the client must release the local request and preserve any matching result or JSON-RPC error that won arbitration.

**syncCommit** `18edd468a5be7b003f4e82544a62b27693a56dce`

## Run

From the repository root, use Java, TLC (tested with revision `6926ea7`), Lean 4.19.0 and the workspace Rust toolchain. Set `TLC_JAR` for a jar outside `~/.cache/tla/tla2tools.jar` and `LEAN_BIN` for a Lean executable outside PATH.

```sh
python3 test-support/verify_lifecycles.py McpRequest
```

Add `--formal-only` to skip Rust. The runner applies [negative controls](model/mutations.json) to temporary copies and checks the failed rule or proof. Use pstack's `/statechart` with [the model](model/McpRequest.tla), [configuration](model/McpRequest.cfg) and [view](model/McpRequest.view.mjs) to inspect the trace.

## Compare the first divergent action with Rust

| Rule | Boundary under src/tools/mcp | Rust witness |
| --- | --- | --- |
| NoLateDispatch | `streamable_http.rs` handles admission and outbound dispatch separately. If termination won before `begin_dispatch`, the sender must refuse. | `cancellation_before_dispatch_settles_only_when_the_seam_refuses` |
| ReportAfterRelease, CancelSettles | `register`, `end_dispatch`, `release_http` and `no_further_dispatch` settle ownership via `settle_entry`. In `request.rs`, `settle_post_frontier_cancellation` waits for the proof. | `the_release_proof_resolves_only_after_every_local_owner_is_dropped` |
| OnlyCorrelated, DecisionPreserved | `request.rs` arbitrates cancellation with the response. In `outcome.rs`, `is_correlated_remote_response` distinguishes a remote reply from local cancellation or channel closure. | `a_streamable_http_response_that_won_arbitration_survives_a_later_cancellation`, `cancellation_without_a_remote_response_is_exactly_one_outcome_unknown` |

In `streamable_http.rs`, `post_message_with_response_limits` passes the whole POST future to `owned_post`. For a tool request this includes obtaining authorization and observing the response while local ownership is held. The model treats those steps as work within the request and makes no claim about the authorization policy.

In a scratch copy, bypass the termination check in `begin_dispatch`. The first witness should fail when the stale sender proceeds. Restore the guard and rerun. Reproduce new traces in Rust before calling them product defects. If Rust excludes the trace, update the transition that admitted it.

## Limits

TLC explores one enqueued tool call. Dispatch may start before admission is recorded. Decide abstracts the response race and final response check into one step. A correlated response requires an eligible POST. Local release says nothing about remote execution. Weak fairness assumes local progress, including eventual release. This excludes a permanently stuck transport. Timing, pre-enqueue refusal, peer behavior, and replay across connections remain outside this model.

[Lean](model/McpRequest.lean) checks the evidence classification, the report condition and independence from another request's release for arbitrary natural-number IDs. It assumes the request map supplies the correct evidence. Use pstack's `/maintain-formal-verification-skill` after changing these boundaries and advance the sync commit after rerunning the checks.
