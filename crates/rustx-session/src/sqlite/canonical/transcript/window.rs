use crate::sqlite::{Connection, StoreError, params, sqlite_error};

pub(in crate::sqlite) const HEADERS: &str = "t.position,t.native_reference_kind,
    CASE WHEN t.native_reference_kind='message'
         THEN COALESCE(json_extract(t.header_json,'$.identity'),'ledger:'||t.ledger_position)
         ELSE COALESCE(json_extract(t.header_json,'$.reference_id'),'transcript:'||t.position) END,
    t.header_json,t.ledger_position,t.journal_position,
    CASE WHEN t.native_reference_kind='message' AND octet_length(t.record)<=16384 THEN t.record END, t.attempt_id";

pub(in crate::sqlite) fn rows<T>(
    connection: &Connection,
    columns: &'static str,
    range: std::ops::RangeInclusive<i64>,
    limit: usize,
    backwards: bool,
    forked: bool,
    map: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, StoreError> {
    let (start, end) = range.into_inner();
    let order = if backwards { "DESC" } else { "ASC" };
    let error = |err| sqlite_error(&err, "read transcript segment");
    let mut page = Vec::new();
    let local = |page: &mut Vec<T>| -> rusqlite::Result<()> {
        let mut statement = connection.prepare_cached(&format!(
            "SELECT {columns} FROM main.visible_transcript t
             WHERE t.position BETWEEN ?1 AND ?2 ORDER BY t.position {order} LIMIT ?3"
        ))?;
        for row in statement.query_map(params![start, end, limit - page.len()], &map)? {
            page.push(row?);
        }
        Ok(())
    };
    if backwards {
        local(&mut page).map_err(error)?;
    }
    if forked && page.len() < limit {
        let mut chain = connection
            .prepare_cached(&format!(
                "SELECT id,through,transcript FROM temp.fork_chain ORDER BY id {order}"
            ))
            .map_err(error)?;
        let mut segments = chain.query([]).map_err(error)?;
        let mut statement = connection
            .prepare_cached(&format!(
                "SELECT {columns} FROM temp.inherited_transcript_candidates t
             WHERE t.conversation_id=?1 AND t.position BETWEEN ?2 AND ?3
               AND (t.native_reference_kind='fork_terminal' OR t.position<=?4)
             ORDER BY t.position {order} LIMIT ?5"
            ))
            .map_err(error)?;
        while let Some(segment) = segments.next().map_err(error)? {
            let owner: i64 = segment.get(0).map_err(error)?;
            let last_message: i64 = segment.get(1).map_err(error)?;
            let transcript_end: i64 = segment.get(2).map_err(error)?;
            if transcript_end < start {
                continue;
            }
            for row in statement
                .query_map(
                    params![
                        owner,
                        start,
                        end.min(transcript_end),
                        last_message,
                        limit - page.len()
                    ],
                    &map,
                )
                .map_err(error)?
            {
                page.push(row.map_err(error)?);
            }
            if page.len() == limit {
                break;
            }
        }
    }
    if !backwards && page.len() < limit {
        local(&mut page).map_err(error)?;
    }
    Ok(page)
}
