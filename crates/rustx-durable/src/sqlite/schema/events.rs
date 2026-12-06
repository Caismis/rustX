macro_rules! constraint {
    () => {
        concat!(
            "CONSTRAINT events_identity CHECK(sequence>0 AND (",
            "event_id = conversation_id || '-event-' || sequence OR ",
            "substr(CAST(event_id AS BLOB),1,length(CAST(conversation_id AS BLOB))+7) != CAST(conversation_id || '-event-' AS BLOB) OR ",
            "NOT (CAST(substr(CAST(event_id AS BLOB),length(CAST(conversation_id AS BLOB))+8) AS TEXT) = '0' OR ",
            "CAST(substr(CAST(event_id AS BLOB),length(CAST(conversation_id AS BLOB))+8,1) AS TEXT) BETWEEN '1' AND '9') OR ",
            "ltrim(CAST(substr(CAST(event_id AS BLOB),length(CAST(conversation_id AS BLOB))+8) AS TEXT),'0123456789') != ''))"
        )
    };
}
pub(crate) use constraint;

macro_rules! table {
    () => {
        concat!(
            "CREATE TABLE IF NOT EXISTS events (
                observation_kind TEXT CHECK(observation_kind IS NULL OR length(observation_kind)<=128),
                trace_anchor_total INTEGER CHECK(trace_anchor_total > 0),
                observation_unavailable INTEGER NOT NULL DEFAULT 0 CHECK(observation_unavailable IN (0,1)),
                observation_transcript INTEGER,
                observation_witness BLOB CHECK(observation_witness IS NULL OR length(observation_witness)<=49152),
                observation_assistant_ledger INTEGER,
                observation_tool_ledger INTEGER,observation_tool_block INTEGER,
                observation_tool_phase INTEGER CHECK(observation_tool_phase IS NULL OR observation_tool_phase IN (1,2)),
                observation_turn_required INTEGER NOT NULL DEFAULT 0 CHECK(observation_turn_required IN (0,1)),
                observation_turn_ordinal INTEGER, observation_turn_anchor INTEGER,
                observation_turn_header BLOB CHECK(observation_turn_header IS NULL OR length(observation_turn_header)<=16384),
                observation_turn_prompt BLOB CHECK(observation_turn_prompt IS NULL OR length(observation_turn_prompt)<=512),
                observation_turn_prompt_positive INTEGER NOT NULL DEFAULT 0 CHECK(observation_turn_prompt_positive IN (0,1)),
                event_timestamp TEXT NOT NULL,

                observation_owner_holes INTEGER GENERATED ALWAYS AS (observation_turn_required=1 AND observation_turn_header IS NULL) VIRTUAL,
                sequence INTEGER PRIMARY KEY,
                event_id TEXT NOT NULL,
                conversation_id TEXT NOT NULL REFERENCES rustx_store(conversation_id),
                attempt_id TEXT,
                turn_id TEXT,
                attempt_key GENERATED ALWAYS AS (",
            crate::sqlite::event_owner_key::attempt!("attempt_id", "conversation_id"),
            ") VIRTUAL,
                turn_key GENERATED ALWAYS AS (",
            crate::sqlite::event_owner_key::turn!("turn_id"),
            ") VIRTUAL,
                event_kind GENERATED ALWAYS AS (json_extract(event_json,'$.event.type')) VIRTUAL,
                event_owner_kind GENERATED ALWAYS AS (json_extract(event_json,'$.event.owner.type')) VIRTUAL,
                event_request_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.request_id')) VIRTUAL,
                event_message_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.message_id')) VIRTUAL,
                event_tool_call_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.tool_call_id')) VIRTUAL,
                event_operation_id GENERATED ALWAYS AS (coalesce(json_extract(event_json,'$.event.operation_id'), CASE WHEN event_kind='compaction_operation_updated' THEN json_extract(event_json,'$.event.status.operation_id') END)) VIRTUAL,
                event_execution_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.execution_id')) VIRTUAL,
                event_subagent_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.subagent_id')) VIRTUAL,
                event_run_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.run_id')) VIRTUAL,
                event_interaction_id GENERATED ALWAYS AS (json_extract(event_json,'$.event.interaction_id')) VIRTUAL,
                event_call_id GENERATED ALWAYS AS (coalesce(json_extract(event_json,'$.event.call_id'), json_extract(event_json,'$.event.owner.call_id'))) VIRTUAL,
                event_instance GENERATED ALWAYS AS (json_extract(event_json,'$.event.instance')) VIRTUAL,
                event_instance_run GENERATED ALWAYS AS (json_extract(event_json,'$.event.instance.block.run')) VIRTUAL,
                event_workflow_agent_node GENERATED ALWAYS AS (COALESCE(json_extract(event_json,'$.event.origin.node_id'), json_extract(event_json,'$.event.node_id'))) VIRTUAL,
                event_json TEXT NOT NULL,
                event_json_digest BLOB CHECK(event_json_digest IS NULL OR length(event_json_digest)=32),",
            crate::sqlite::schema::events::constraint!(),
            ")"
        )
    };
}
pub(crate) use table;
