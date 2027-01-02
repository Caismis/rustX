//! The attempt index groups the facts for one response, its terminal events
//! and the statistics tail into contiguous ranges. Other event types stay text.
use rusqlite::types::Value;

macro_rules! journal_keys {
    ($consumer:ident) => {
        crate::sqlite::event_kind_key::$consumer! {
            model_request_started = 3,
            model_request_completed = 4,
            inbound_turn_adopted = 1,
            attempt_started = 2,
            turn_started = 12,
            assistant_message_committed = 6,
            turn_completed = 16,
            attempt_completed = 7,
            tool_call_requested = 17,
            tool_execution_started = 13,
            tool_execution_completed = 14,
            tool_execution_failed = 15,
            model_request_failed = 5,
            attempt_cancelled = 8,
            attempt_failed = 9,
            attempt_timed_out = 10,
            attempt_limit_exceeded = 11,
            model_retry_scheduled = 0,
        }
    };
}
pub(crate) use journal_keys;

macro_rules! bind_keys {
    ($($name:ident = $code:literal),+ $(,)?) => {
        macro_rules! journal_key {
            $(($name) => { $code };)+
        }

        #[must_use]
        pub fn parameter(kind: &str) -> Value {
            match kind {
                $(stringify!($name) => Value::Integer($code),)+
                _ => Value::Text(kind.to_owned()),
            }
        }
    };
}
pub(crate) use bind_keys;
journal_keys!(bind_keys);

macro_rules! key_expression {
    ($($name:ident = $code:literal),+ $(,)?) => {
        concat!("CASE event_kind",
            $(" WHEN '", stringify!($name), "' THEN ", $code,)+
            " ELSE CASE WHEN typeof(event_kind)='text' THEN event_kind END END")
    };
}
pub(crate) use key_expression;
