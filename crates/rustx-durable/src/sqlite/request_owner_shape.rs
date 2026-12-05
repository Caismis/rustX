//! Sparse index over invalid request-owner shapes.
use super::{Connection, ConversationStoreError};

const NAME: &str = "events_invalid_request_owner_idx";
// json_quote preserves JSON objects and safely quotes scalar owner corruption.
// Removing exactly the allowed keys avoids subqueries in a partial-index predicate.
const INVALID: &str = r"event_kind IN
 ('model_request_started','model_request_completed','model_request_failed')
 AND NOT COALESCE((
 json_type(event_json,'$.event.owner')='object' AND (
  (event_owner_kind='agent'
   AND json_type(event_json,'$.event.owner.identity')='object'
   AND json_remove(json_quote(json_extract(event_json,'$.event.owner')),'$.type','$.identity')='{}'
   AND json_remove(json_quote(json_extract(event_json,'$.event.owner.identity')),'$.attempt_id','$.turn','$.retry_number')='{}'
   AND json_type(event_json,'$.event.owner.identity.attempt_id')='text'
   AND json_type(event_json,'$.event.owner.identity.turn')='text'
   AND json_type(event_json,'$.event.owner.identity.retry_number')='integer'
   AND json_extract(event_json,'$.event.owner.identity.retry_number') BETWEEN 0 AND 4294967295)
  OR
  (event_owner_kind='auxiliary'
   AND json_remove(json_quote(json_extract(event_json,'$.event.owner')),'$.type','$.call_id','$.ordinal')='{}'
   AND json_type(event_json,'$.event.owner.call_id')='text'
   AND json_type(event_json,'$.event.owner.ordinal')='integer'
   AND json_extract(event_json,'$.event.owner.ordinal') BETWEEN 0 AND 4294967295)
  )),0)";

fn definition() -> String {
    format!("CREATE INDEX IF NOT EXISTS {NAME} ON events(sequence) WHERE {INVALID}")
}

pub fn create_schema(connection: &Connection) -> Result<(), ConversationStoreError> {
    connection.execute_batch(&definition()).map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("create request owner shape index: {error}"))
    })
}

#[cfg(test)]
fn query() -> String {
    format!("SELECT EXISTS(SELECT 1 FROM events INDEXED BY {NAME} WHERE {INVALID} LIMIT 1)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::StatementStatus;

    #[test]
    fn auxiliary_owner_shape_probe_is_constant_and_rejects_unknown_fields() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE events(sequence INTEGER PRIMARY KEY,event_json TEXT NOT NULL,event_kind GENERATED ALWAYS AS (json_extract(event_json,'$.event.type')) STORED,event_owner_kind GENERATED ALWAYS AS (json_extract(event_json,'$.event.owner.type')) VIRTUAL)",
            )
            .unwrap();
        create_schema(&connection).unwrap();
        let valid = r#"{"event":{"type":"model_request_completed","owner":{"type":"agent","identity":{"attempt_id":"a","turn":"1","retry_number":0}}}}"#;
        let steps = |connection: &Connection| {
            let mut query = connection.prepare(&query()).unwrap();
            assert!(!query.query_row([], |row| row.get::<_, bool>(0)).unwrap());
            query.get_status(StatementStatus::VmStep)
        };
        connection
            .execute("INSERT INTO events VALUES(1,?1)", [valid])
            .unwrap();
        let small = steps(&connection);
        for sequence in 2..=2000 {
            connection
                .execute(
                    "INSERT INTO events VALUES(?1,?2)",
                    rusqlite::params![sequence, valid],
                )
                .unwrap();
        }
        assert_eq!(steps(&connection), small);
    }
}
