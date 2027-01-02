//! Integer discriminants for every `RuntimeEvent` variant.
//! Existing codes `0..=17` remain contiguous for hot attempt/statistic range scans.
use rusqlite::types::Value;
use rustx_events::types::RuntimeEvent;

macro_rules! journal_keys {
    ($consumer:ident) => {
        crate::sqlite::event_kind_key::$consumer! {
            model_retry_scheduled = 0,
            inbound_turn_adopted = 1,
            attempt_started = 2,
            model_request_started = 3,
            model_request_completed = 4,
            model_request_failed = 5,
            assistant_message_committed = 6,
            attempt_completed = 7,
            attempt_cancelled = 8,
            attempt_failed = 9,
            attempt_timed_out = 10,
            attempt_limit_exceeded = 11,
            turn_started = 12,
            tool_execution_started = 13,
            tool_execution_completed = 14,
            tool_execution_failed = 15,
            turn_completed = 16,
            tool_call_requested = 17,
            hook_run_started = 18,
            hook_stop_boundary = 19,
            hook_run_settled = 20,
            goal = 21,
            native_tool_invocation = 22,
            context_contribution_emitted = 23,
            auxiliary_call_started = 24,
            auxiliary_retry_scheduled = 25,
            auxiliary_call_settled = 26,
            tool_execution_progress = 27,
            tool_execution_deadline_fired = 28,
            tool_execution_cancellation_requested = 29,
            tool_execution_settlement_observed = 30,
            tool_execution_settlement_control_failed = 31,
            tool_message_committed = 32,
            compaction_started = 33,
            compaction_operation_updated = 34,
            compaction_chunk_accepted = 35,
            compaction_skipped = 36,
            compaction_cancelled = 37,
            compaction_completed = 38,
            compaction_failed = 39,
            background_execution_committed = 40,
            background_terminal_published = 41,
            subagent_ownership_committed = 42,
            agent_activation_admission = 43,
            subagent_terminal_published = 44,
            subagent_physical_settlement_proven = 45,
            subagent_terminal_settled = 46,
            workflow_started = 47,
            workflow_block_started = 48,
            workflow_loop_iteration_admitted = 49,
            workflow_loop_iteration_settled = 50,
            workflow_loop_exited = 51,
            workflow_block_settled = 52,
            workflow_node_started = 53,
            workflow_node_input_recorded = 54,
            workflow_node_output_recorded = 55,
            workflow_node_waiting = 56,
            workflow_delivery_committed = 57,
            workflow_node_settled = 58,
            workflow_agent_admitted = 59,
            workflow_agent_output_committed = 60,
            workflow_branch_selected = 61,
            workflow_completed = 62,
            workflow_failed = 63,
            workflow_cancelled = 64,
            interaction_requested = 65,
            interaction_settled = 66,
            configuration_applied = 67,
        }
    };
}

macro_rules! bind_keys {
    ($($name:ident = $code:literal),+ $(,)?) => {
        macro_rules! journal_key {
            $(($name) => { $code };)+
        }

        #[must_use]
        pub fn code_for_name(kind: &str) -> Option<i64> {
            match kind {
                $(stringify!($name) => Some($code),)+
                _ => None,
            }
        }

        #[must_use]
        pub fn name_for_code(code: i64) -> Option<&'static str> {
            match code {
                $($code => Some(stringify!($name)),)+
                _ => None,
            }
        }

        #[must_use]
        pub fn parameter(kind: &str) -> Value {
            code_for_name(kind).map_or_else(|| Value::Text(kind.to_owned()), Value::Integer)
        }
    };
}
pub(crate) use bind_keys;
journal_keys!(bind_keys);

#[must_use]
pub fn code_for_event(event: &RuntimeEvent) -> i64 {
    code_for_name(event.as_ref()).expect("every RuntimeEvent variant has a kind_code")
}
