//! Lossless numeric keys for the runtime's existing owner spelling.
//! Exact round trips alone become integers. Other producer identities keep
//! their original SQLite type in generated columns without affinity, so text
//! aliases cannot collide with an encoded integer.

macro_rules! attempt {
    ($value:literal, $conversation:literal) => {
        concat!(
            "CASE WHEN ",
            $value,
            " IS NULL THEN NULL WHEN ",
            $value,
            "=",
            $conversation,
            "||'-attempt-'||CAST(substr(",
            $value,
            ",length(",
            $conversation,
            ")+10) AS INTEGER) THEN CAST(substr(",
            $value,
            ",length(",
            $conversation,
            ")+10) AS INTEGER) ELSE ",
            $value,
            " END"
        )
    };
}
pub(crate) use attempt;

macro_rules! turn {
    ($value:literal) => {
        concat!(
            "CASE WHEN ",
            $value,
            "=CAST(CAST(",
            $value,
            " AS INTEGER) AS TEXT) THEN CAST(",
            $value,
            " AS INTEGER) ELSE ",
            $value,
            " END"
        )
    };
}
pub(crate) use turn;

macro_rules! attempt_parameter {
    ($value:literal) => {
        concat!("rustx_attempt_key(", $value, ")")
    };
}
pub(crate) use attempt_parameter;
