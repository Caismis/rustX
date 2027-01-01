macro_rules! constraint {
    () => {
        concat!(
            "CONSTRAINT entries_event_identity CHECK(wire_sequence IS NULL OR (event_timestamp IS NOT NULL AND event_id IS NOT NULL AND (",
            "event_id = wire_conversation_id || '-event-' || wire_sequence OR ",
            "substr(CAST(event_id AS BLOB),1,length(CAST(wire_conversation_id AS BLOB))+7) != CAST(wire_conversation_id || '-event-' AS BLOB) OR ",
            "NOT (CAST(substr(CAST(event_id AS BLOB),length(CAST(wire_conversation_id AS BLOB))+8) AS TEXT) = '0' OR ",
            "CAST(substr(CAST(event_id AS BLOB),length(CAST(wire_conversation_id AS BLOB))+8,1) AS TEXT) BETWEEN '1' AND '9') OR ",
            "ltrim(CAST(substr(CAST(event_id AS BLOB),length(CAST(wire_conversation_id AS BLOB))+8) AS TEXT),'0123456789') != '')))"
        )
    };
}
pub(crate) use constraint;

macro_rules! columns {
    () => {
        concat!(
            "trace_anchor_total INTEGER CHECK(trace_anchor_total > 0),
                observation_unavailable INTEGER NOT NULL DEFAULT 0 CHECK(observation_unavailable BETWEEN 0 AND 1),

                observation_witness BLOB CHECK(observation_witness IS NULL OR length(observation_witness)<=49152),
                observation_assistant_ledger INTEGER,
                observation_tool_ledger INTEGER,observation_tool_block INTEGER,observation_tool_ordinal INTEGER,
                observation_tool_phase INTEGER CHECK(observation_tool_phase BETWEEN 1 AND 2),
                oversized_attempt_bytes INTEGER CHECK(oversized_attempt_bytes>512),
                observation_turn_ordinal INTEGER, observation_turn_anchor INTEGER, branch_turn_rank INTEGER,
                observation_turn_prompt INTEGER CHECK(observation_turn_prompt>0),
                event_timestamp TEXT,

                event_id TEXT,
                attempt_id TEXT,
                turn_id TEXT,
                attempt_key ANY GENERATED ALWAYS AS (",
            crate::sqlite::event_owner_key::attempt!("attempt_id", "wire_conversation_id"),
            ") STORED,
                turn_key ANY GENERATED ALWAYS AS (",
            crate::sqlite::event_owner_key::turn!("turn_id"),
            ") VIRTUAL,
                event_kind ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.type')) VIRTUAL,
                event_kind_key ANY GENERATED ALWAYS AS (",
            crate::sqlite::event_kind_key::journal_keys!(key_expression),
            ") STORED,
                event_owner_kind ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.owner.type')) VIRTUAL,
                event_request_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.request_id')) VIRTUAL,
                event_message_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.message_id')) VIRTUAL,
                event_tool_call_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.tool_call_id')) VIRTUAL,
                event_operation_id ANY GENERATED ALWAYS AS (coalesce(json_extract(event_json,'$.event.operation_id'), CASE WHEN event_kind='compaction_operation_updated' THEN json_extract(event_json,'$.event.status.operation_id') END)) VIRTUAL,
                event_execution_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.execution_id')) VIRTUAL,
                event_subagent_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.subagent_id')) VIRTUAL,
                event_run_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.run_id')) VIRTUAL,
                event_interaction_id ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.interaction_id')) VIRTUAL,
                event_call_id ANY GENERATED ALWAYS AS (coalesce(json_extract(event_json,'$.event.call_id'), json_extract(event_json,'$.event.owner.call_id'))) VIRTUAL,
                event_instance ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.instance')) VIRTUAL,
                event_instance_run ANY GENERATED ALWAYS AS (json_extract(event_json,'$.event.instance.block.run')) VIRTUAL,
                event_workflow_agent_node ANY GENERATED ALWAYS AS (COALESCE(json_extract(event_json,'$.event.origin.node_id'), json_extract(event_json,'$.event.node_id'))) VIRTUAL,
                event_json TEXT,
                inline_event TEXT GENERATED ALWAYS AS (CASE WHEN observation_witness IS NULL AND octet_length(event_json)<=16384 THEN event_json END) VIRTUAL,"
        )
    };
}
pub(crate) use columns;

pub(crate) const INDEXES: &str = "
CREATE UNIQUE INDEX IF NOT EXISTS entries_journal_alias_idx ON entries(conversation_id,event_id) WHERE event_id != wire_conversation_id || '-event-' || wire_sequence;
CREATE UNIQUE INDEX IF NOT EXISTS entries_journal_job_handle_idx ON entries(CAST(json_extract(event_json,'$.event.job_id') AS INTEGER)) WHERE event_kind='background_execution_committed';
CREATE INDEX IF NOT EXISTS entries_journal_observation_tool_lifecycle_idx ON entries(conversation_id,observation_tool_ledger,observation_tool_block,observation_tool_phase,wire_sequence) WHERE observation_tool_phase IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_journal_observation_tool_idx ON entries(conversation_id,event_tool_call_id,attempt_key,event_kind_key,wire_sequence) WHERE event_tool_call_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_journal_trace_anchors_idx ON entries(conversation_id,wire_sequence) WHERE trace_anchor_total IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_journal_observation_unavailable_idx ON entries(conversation_id,wire_sequence) WHERE observation_unavailable=1;

CREATE UNIQUE INDEX IF NOT EXISTS entries_branch_rank ON entries(conversation_id,branch_turn_rank) WHERE branch_turn_rank IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_branch_cut ON entries(conversation_id,id) WHERE branch_turn_rank IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS entries_journal_observation_turn_ordinal_idx ON entries(conversation_id,observation_turn_ordinal) WHERE observation_turn_ordinal IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_journal_observation_turn_anchor_idx ON entries(conversation_id,observation_turn_anchor,wire_sequence) WHERE observation_turn_anchor IS NOT NULL;
CREATE INDEX IF NOT EXISTS entries_journal_observation_turn_prompt_idx ON entries(conversation_id,attempt_key,wire_sequence) WHERE observation_turn_prompt IS NOT NULL;
";
