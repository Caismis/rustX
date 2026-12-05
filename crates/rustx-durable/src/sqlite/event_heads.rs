//! Two shared B-trees for four optional event heads. A lookup seeks the last
//! sequence in each of the two exact masks containing its bit, then selects the
//! newer of those two rows. It never scans unrelated headers or sorts history.
pub const STATISTICS: &str = "SELECT sequence,
    CASE WHEN typeof(observation_statistics)='blob' AND length(observation_statistics)<=98340 THEN observation_statistics ELSE 0 END
    FROM events WHERE sequence=(SELECT max(sequence) FROM (
        SELECT (SELECT sequence FROM events INDEXED BY events_aggregate_heads_idx
            WHERE observation_aggregate_heads>0 AND observation_aggregate_heads=2
            AND sequence<=?1 ORDER BY sequence DESC LIMIT 1) AS sequence
        UNION ALL
        SELECT (SELECT sequence FROM events INDEXED BY events_aggregate_heads_idx
            WHERE observation_aggregate_heads>0 AND observation_aggregate_heads=3
            AND sequence<=?1 ORDER BY sequence DESC LIMIT 1)
    ))";

pub const TRACE_TOTAL: &str = "SELECT EXISTS(
    SELECT 1 FROM events INDEXED BY events_aggregate_holes_idx
    WHERE observation_aggregate_holes>0 AND observation_aggregate_holes IN (2,3,6,7)
    AND sequence<=?1), (SELECT observation_trace_total FROM events WHERE sequence=(
    SELECT max(sequence) FROM (
        SELECT (SELECT sequence FROM events INDEXED BY events_aggregate_heads_idx
            WHERE observation_aggregate_heads>0 AND observation_aggregate_heads=1
            AND sequence<=?1 ORDER BY sequence DESC LIMIT 1) AS sequence
        UNION ALL
        SELECT (SELECT sequence FROM events INDEXED BY events_aggregate_heads_idx
            WHERE observation_aggregate_heads>0 AND observation_aggregate_heads=3
            AND sequence<=?1 ORDER BY sequence DESC LIMIT 1)
    )))";

pub const EXECUTION: &str = concat!(
    "SELECT observation_execution,observation_execution_owner FROM events WHERE sequence=(
    SELECT max(sequence) FROM (
        SELECT (SELECT sequence FROM events INDEXED BY events_attempt_heads_idx
            WHERE observation_attempt_heads>0 AND attempt_key = ",
    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
    " AND observation_attempt_heads=1
            AND sequence<=?2 ORDER BY sequence DESC LIMIT 1) AS sequence
        UNION ALL
        SELECT (SELECT sequence FROM events INDEXED BY events_attempt_heads_idx
            WHERE observation_attempt_heads>0 AND attempt_key = ",
    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
    " AND observation_attempt_heads=3
            AND sequence<=?2 ORDER BY sequence DESC LIMIT 1)
    ))"
);

pub const MEMBERS: &str = concat!(
    "SELECT observation_members FROM events WHERE sequence=(
    SELECT max(sequence) FROM (
        SELECT (SELECT sequence FROM events INDEXED BY events_attempt_heads_idx
            WHERE observation_attempt_heads>0 AND attempt_key = ",
    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
    " AND observation_attempt_heads=2
            AND sequence<=?2 ORDER BY sequence DESC LIMIT 1) AS sequence
        UNION ALL
        SELECT (SELECT sequence FROM events INDEXED BY events_attempt_heads_idx
            WHERE observation_attempt_heads>0 AND attempt_key = ",
    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
    " AND observation_attempt_heads=3
            AND sequence<=?2 ORDER BY sequence DESC LIMIT 1)
    ))"
);

#[cfg(test)]
mod tests;
