use super::sql_error;
use crate::StoreError;
use crate::sqlite::statements::FixedStatements;
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

macro_rules! address {
    () => {
        "scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind=?2 AND key=?3"
    };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentValue {
    pub content: String,
    pub appends: Vec<String>,
}

pub fn put_document_current(
    tx: &Connection,
    scope: &str,
    kind: &str,
    key: &str,
    position: Option<u64>,
    content: &str,
) -> Result<(), StoreError> {
    tx.execute(
        concat!("DELETE FROM documents WHERE ", address!(), " AND seq>1"),
        params![scope, kind, key],
    )
    .map_err(|error| sql_error("clear document appends", &error))?;
    tx.execute(
        "INSERT INTO documents(scope,kind,key,seq,position,content)
         VALUES(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END,?2,?3,1,?4,?5)
         ON CONFLICT(scope,kind,key,seq) DO UPDATE SET position=excluded.position,content=excluded.content",
        params![scope, kind, key, position, content],
    ).map_err(|error| sql_error("replace document", &error))?;
    Ok(())
}

pub fn create_document_base(
    tx: &Transaction<'_>,
    scope: &str,
    kind: &str,
    key: &str,
    position: Option<u64>,
    content: &str,
) -> Result<u64, StoreError> {
    tx.execute(
        "INSERT INTO documents(scope,kind,key,seq,position,content)
         VALUES(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END,?2,?3,1,?4,?5)",
        params![scope, kind, key, position, content],
    )
    .map_err(|error| sql_error("create document", &error))?;
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
pub fn create_request_document_base(
    tx: &Transaction<'_>,
    scope: &str,
    key: &str,
    position: u64,
    retry_number: u32,
    provisional_id: &str,
    predecessor: Option<&str>,
    catalog_digest: &str,
    content: &str,
) -> Result<u64, StoreError> {
    tx.execute_cached(
        "INSERT INTO documents(scope,kind,key,seq,position,request_retry_number,request_provisional_id,predecessor,request_catalog_digest,content)
         VALUES(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END,'request',?2,1,?3,?4,?5,?6,?7,?8)",
        params![scope, key, position, retry_number, provisional_id, predecessor, catalog_digest, content],
    )
    .map_err(|error| sql_error("create request document", &error))?;
    Ok(1)
}

pub fn append_document_revision(
    tx: &Transaction<'_>,
    scope: &str,
    kind: &str,
    key: &str,
    content: &str,
) -> Result<u64, StoreError> {
    tx.query_row(
        concat!(
            "INSERT INTO documents(scope,kind,key,seq,content)
                 SELECT scope,kind,key,seq+1,?4 FROM documents WHERE ",
            address!(),
            " ORDER BY seq DESC LIMIT 1 RETURNING seq"
        ),
        params![scope, kind, key, content],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| sql_error("append document", &e))?
    .ok_or_else(|| StoreError::InvalidReference("document append has no stored base".into()))
}

pub fn retire_document(
    tx: &Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<(), StoreError> {
    tx.execute(
        concat!("DELETE FROM documents WHERE ", address!()),
        params![scope, kind, key],
    )
    .map_err(|error| sql_error("retire document", &error))?;
    Ok(())
}

pub fn read_document(
    connection: &Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<Option<DocumentValue>, StoreError> {
    let mut statement = connection
        .prepare_cached(concat!(
            "SELECT seq,content FROM documents WHERE ",
            address!(),
            " ORDER BY seq"
        ))
        .map_err(|e| sql_error("prepare document read", &e))?;
    let mut rows = statement
        .query_map(params![scope, kind, key], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| sql_error("read document", &e))?
        .enumerate()
        .map(|(index, row)| {
            let (seq, content) = row.map_err(|e| sql_error("read document row", &e))?;
            if seq != index + 1 {
                return Err(StoreError::Storage("missing document page".into()));
            }
            Ok(content)
        });
    let Some(content) = rows.next().transpose()? else {
        return Ok(None);
    };
    Ok(Some(DocumentValue {
        content,
        appends: rows.collect::<Result<_, _>>()?,
    }))
}

pub fn read_positioned_document(
    connection: &Connection,
    scope: &str,
    kind: &str,
    key: &str,
    through: u64,
) -> Result<Option<String>, StoreError> {
    connection
        .query_row(
            concat!(
                "SELECT content FROM documents WHERE ",
                address!(),
                " AND seq=1 AND position<=?4"
            ),
            params![scope, kind, key, through],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| sql_error("read positioned document", &e))
}

pub(crate) fn live_revision(
    connection: &Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<Option<u64>, StoreError> {
    connection
        .query_row(
            concat!(
                "SELECT seq FROM documents WHERE ",
                address!(),
                " ORDER BY seq DESC LIMIT 1"
            ),
            params![scope, kind, key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| sql_error("read document head", &e))
}

#[cfg(test)]
mod tests {
    use super::{
        append_document_revision, create_document_base, put_document_current, read_document,
        read_positioned_document, retire_document,
    };
    use crate::Session;
    use rustx_identity::ConversationId;

    const CONVERSATION: &str = "conv_012a15b6-1fab-7b45-a849-f22b681fd8ab";

    #[test]
    fn a_base_replaces_the_fixed_slot_and_appends_extend_it() {
        let store = Session::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        put_document_current(&tx, CONVERSATION, "goal", "", None, "{\"v\":1}").expect("base");
        assert_eq!(
            append_document_revision(&tx, CONVERSATION, "goal", "", "{\"v\":2}").expect("append"),
            2
        );
        let value = read_document(&tx, CONVERSATION, "goal", "")
            .expect("read")
            .expect("present");
        assert_eq!(value.content, "{\"v\":1}");
        assert_eq!(value.appends, ["{\"v\":2}"]);

        put_document_current(&tx, CONVERSATION, "goal", "", None, "{\"v\":3}").expect("rebase");
        let value = read_document(&tx, CONVERSATION, "goal", "")
            .expect("read")
            .expect("present");
        assert_eq!(value.content, "{\"v\":3}");
        assert_eq!(value.appends, Vec::<String>::new());
    }

    #[test]
    fn retirement_reads_as_absent_and_an_append_needs_a_base() {
        let store = Session::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        assert!(append_document_revision(&tx, CONVERSATION, "authority", "agent-1", "{}").is_err());
        put_document_current(&tx, CONVERSATION, "authority", "agent-1", None, "{}").expect("base");
        retire_document(&tx, CONVERSATION, "authority", "agent-1").expect("retire");
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-1").expect("read"),
            None
        );
        assert!(append_document_revision(&tx, CONVERSATION, "authority", "agent-1", "{}").is_err());
        put_document_current(&tx, CONVERSATION, "authority", "agent-1", None, "{}")
            .expect("recreate");
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-1")
                .expect("read")
                .expect("present")
                .content,
            "{}"
        );
        retire_document(&tx, CONVERSATION, "authority", "agent-2").expect("absent retire");
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-2").expect("read"),
            None
        );
    }

    #[test]
    fn an_admitted_base_carries_its_position_and_a_frozen_key_is_write_once() {
        let store = Session::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        put_document_current(&tx, CONVERSATION, "goal", "", Some(7), "{\"v\":1}").expect("base");
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "", 7)
                .expect("position")
                .as_deref(),
            Some("{\"v\":1}")
        );
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "absent", 7).expect("absent"),
            None
        );
        put_document_current(&tx, CONVERSATION, "goal", "", Some(9), "{\"v\":2}").expect("rebase");
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "", 7).expect("historical cut"),
            None
        );
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "", 9)
                .expect("rebase position")
                .as_deref(),
            Some("{\"v\":2}")
        );
        assert_eq!(
            read_document(&tx, CONVERSATION, "goal", "")
                .expect("read")
                .expect("present")
                .content,
            "{\"v\":2}"
        );

        assert_eq!(
            create_document_base(&tx, CONVERSATION, "authority", "agent-1", None, "{}")
                .expect("create"),
            1
        );
        assert!(
            create_document_base(
                &tx,
                CONVERSATION,
                "authority",
                "agent-1",
                None,
                "{\"other\":1}"
            )
            .is_err()
        );
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-1")
                .expect("read")
                .expect("present")
                .content,
            "{}"
        );
    }

    #[test]
    fn a_replacement_mutates_one_row() {
        let store = Session::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        put_document_current(&tx, CONVERSATION, "goal", "", None, "{\"v\":1}").expect("base");
        let before = tx.total_changes();
        put_document_current(&tx, CONVERSATION, "goal", "", None, "{\"v\":2}").expect("rebase");
        assert_eq!(tx.total_changes() - before, 1);
    }
}
