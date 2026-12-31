//! Issue #38/#130/#136: transport-independent Runtime Client conformance.
//!
//! Every scenario below runs unchanged through two framings:
//!
//! - `direct` — typed requests straight into `RuntimeClientEndpoint`, the
//!   semantic reference;
//! - `stdio-jsonl` — the same typed requests encoded as JSONL records,
//!   driven through a real `serve_stdio_jsonl_with_io` session over
//!   in-memory byte pipes, and decoded back.
//!
//! A transport is correct exactly when the two are indistinguishable here.
//! These are the internal Runtime Client binding's expectations; no process
//! serves this binding to a client. App Server conformance instead runs
//! `tests/support/app_server_conformance.rs` through both App Server stdio and
//! WebSocket drivers without duplicating semantic expectations.
//!
//! Byte-level framing, record limits, stdout purity, EOF/broken-pipe
//! lifecycle, and backpressure are transport-specific and live in
//! `stdio_transport.rs` (same directory) instead.
//!
//! The MCP capability projection spawns this binary as a real fixture child
//! and is therefore boundary conformance: it lives in
//! `boundary_suites::runtime_client::mcp_capability`. The managed Python
//! package projection (Issue #174) needs a real, network-bound `uv` build
//! and a real `FastMCP` stdio child, so it is boundary conformance too:
//! `boundary_suites::runtime_client::python_capability`.

use super::super::support::runtime_client_conformance as conformance;

proptest::proptest! {
    #![proptest_config(crate::property_runs::Tier::Runtime.config())]
    #[test]
    fn both_drivers_preserve_request_identity_across_attachments(
        history in proptest::collection::vec(
            (proptest::prop_oneof![1_u64..=3, proptest::num::u64::ANY], proptest::bool::ANY), 1..8,
        ),
    ) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            for factory in conformance::all_driver_factories() {
                conformance::generated_attachments(factory.as_ref(), &history).await;
            }
        });
    }
}

macro_rules! conformance_scenarios {
    ($($scenario:ident),* $(,)?) => {
        $(
            mod $scenario {
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn direct() {
                    super::conformance::$scenario(&super::conformance::DirectDriverFactory).await;
                }

                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn stdio_jsonl() {
                    super::conformance::$scenario(&super::conformance::StdioJsonlDriverFactory)
                        .await;
                }
            }
        )*
    };
}

conformance_scenarios!(
    initialize_admits_the_attachment,
    unsupported_protocol_version_is_typed,
    responses_correlate_request_ids,
    a_second_attachment_is_rejected,
    detach_then_reinitialize,
    shutdown_is_not_detach,
    submission_acceptance_is_not_settlement,
    inbound_batches_and_drains,
    cancellation_is_acceptance_not_settlement,
    before_start_cancellation_repairs_runtime_client,
    foreground_tool_lifecycle,
    parallel_tools_keep_independent_identities,
    background_execution_lifecycle,
    agent_status_is_runtime_owned,
    capability_projection_is_deterministic,
    snapshot_and_cursor_linearize,
    resync_required_and_snapshot_repair,
);
