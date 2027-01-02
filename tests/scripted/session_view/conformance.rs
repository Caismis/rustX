use super::super::support::session_view_conformance as conformance;
macro_rules! conformance_scenarios {
    ($($scenario:ident),* $(,)?) => {
        $(
            mod $scenario {
                #[tokio::test(flavor="multi_thread",worker_threads=4)]
                async fn direct(){super::conformance::$scenario().await;}
            }
        )*
    };
}

conformance_scenarios!(
    submission_acceptance_is_not_settlement,
    inbound_batches_and_drains,
    cancellation_is_acceptance_not_settlement,
    before_start_cancellation_repairs_session_view,
    foreground_tool_lifecycle,
    parallel_tools_keep_independent_identities,
    background_execution_lifecycle,
    agent_status_is_runtime_owned,
    capability_projection_is_deterministic,
    snapshot_and_cursor_linearize,
    stale_subscription_converges_without_repair,
);
