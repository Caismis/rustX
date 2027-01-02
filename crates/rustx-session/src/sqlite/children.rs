//! One task per child identity. Only positions point into the immutable journal.
//! The first creation fixes display order, even across later resume attempts.
//! A terminal without physical evidence stays open for proof, never for relaunch.

use super::statements::FixedStatements;
use super::{Session, journal, storage};
use crate::StoreError as Error;
use rusqlite::{Connection, OptionalExtension, params};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope, SubagentOwnershipKind};
use rustx_identity::{AgentId, SubagentId};

#[expect(
    clippy::needless_pass_by_value,
    reason = "map_err transfers the SQLite error"
)]
fn sql(e: rusqlite::Error) -> Error {
    storage(format!("child identity: {e}"))
}

pub(super) fn bind(
    db: &Connection,
    seq: u64,
    agent: &AgentId,
    activation: &SubagentId,
    name: Option<&str>,
    once: bool,
) -> Result<(), Error> {
    // Runs are immutable. An out-of-order creation can leave adjacent runs,
    // but never masks a gap, even when another pending reservation rolls back.
    let numbered = name
        .and_then(|s| s.rsplit_once('_'))
        .and_then(|(prefix, suffix)| {
            let n = suffix.parse::<i64>().ok()?;
            (n > 0 && !suffix.starts_with('0')).then(|| (format!("{prefix}_{}", n - 1), n))
        });
    let changed=db.execute_cached(
        "INSERT INTO tasks(conversation_id,kind,task_key,status,child_ordinal,record)
         VALUES(rustx_conversation_row(),'active_child',?1,'running',
            CASE WHEN ?4 IS NOT NULL THEN 1+coalesce((
                SELECT max(child_ordinal) FROM tasks WHERE conversation_id=rustx_conversation_row() AND kind='active_child' AND child_ordinal IS NOT NULL
            ),0) END,
            json_object('activation',?2,'owner',?3,'created',?3,'name',?4,'once',?5,
                'suffix',?7,'run',CASE WHEN ?7 IS NOT NULL THEN coalesce((
                    SELECT record->>'$.run' FROM tasks WHERE conversation_id=rustx_conversation_row()
                        AND kind='active_child' AND record->>'$.name'=?6
                ),?4) END))
         ON CONFLICT(conversation_id,kind,task_key) DO UPDATE SET status='running',
            record=json_remove(json_set(tasks.record,'$.activation',?2,'$.owner',?3,'$.once',?5),'$.terminal')
         WHERE tasks.status='terminal' AND tasks.record->>'$.name'=?4",
        params![agent.as_str(),activation.as_str(),seq,name,once,numbered.as_ref().map(|n|&n.0),numbered.as_ref().map(|n|n.1)]
    ).map_err(sql)?;
    if changed != 1 {
        return Err(storage("child is still owned or its name changed"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub enum ChildQuery<'a> {
    Unresolved,
    Agent(&'a AgentId),
    Conversation(&'a rustx_identity::ConversationId),
    Name(&'a str),
    /// One-based, immutable creation ordinals in ascending order.
    Ordinals {
        first: usize,
        last: usize,
    },
    Page {
        before: Option<u64>,
        archived: bool,
        limit: usize,
    },
    Workflows(usize),
}

pub struct ChildHead {
    pub ordinal: Option<usize>,
    pub created: u64,
    pub owner: RuntimeEventEnvelope,
    pub terminal: Option<RuntimeEventEnvelope>,
    pub settled: bool,
}

fn fact(
    db: &Connection,
    conversation: &rustx_identity::ConversationId,
    seq: u64,
) -> Result<RuntimeEventEnvelope, Error> {
    db.query_row_cached(
        "SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json
        FROM conversation_entries WHERE wire_sequence=?1",
        [seq],
        |row| Ok(journal::decode_journal_row(row, conversation)),
    )
    .map_err(|_| Error::InvalidReference("missing child fact".to_owned()))?
}

impl crate::SessionReader {
    pub fn agent_frontier(&self) -> Result<(usize, u64, u64), Error> {
        self.lock()?.query_row_cached(
            "SELECT (SELECT coalesce(max(child_ordinal),0) FROM tasks
             WHERE conversation_id=rustx_conversation_row() AND kind='active_child' AND child_ordinal IS NOT NULL),
             subagent_ordinal,record->>'$.event_seq' FROM conversations WHERE id=rustx_conversation_row()",
            [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(sql)
    }

    pub fn child_allocation_recorded(&self, id: &SubagentId) -> Result<bool, Error> {
        use crate::subagent_facts::{admission_event_id, subagent_ownership_event_id};
        use rustx_events::types::AgentActivationAdmissionPhase;
        let db = self.lock()?;
        Ok(
            journal::find_event_sequence(&db, subagent_ownership_event_id(id).as_str())?.is_some()
                || journal::find_event_sequence(
                    &db,
                    admission_event_id(id, &AgentActivationAdmissionPhase::Reserved).as_str(),
                )?
                .is_some(),
        )
    }

    pub fn child_heads(&self, query: ChildQuery<'_>) -> Result<Vec<ChildHead>, Error> {
        use rusqlite::types::Value;
        let (suffix, p1, p2) = match query {
            ChildQuery::Unresolved => (
                "status<>'terminal' AND ?1 IS NULL AND ?2 IS NULL",
                Value::Null,
                Value::Null,
            ),
            ChildQuery::Conversation(id) => (
                "task_key=(SELECT record->>'$.owner_agent' FROM conversations WHERE key=?1 AND owner_conversation_id=rustx_conversation_row()) AND ?2 IS NULL",
                id.as_str().to_owned().into(),
                Value::Null,
            ),
            ChildQuery::Agent(id) => (
                "task_key=?1 AND ?2 IS NULL",
                id.as_str().to_owned().into(),
                Value::Null,
            ),
            ChildQuery::Name(name) => (
                "record->>'$.name'=?1 AND ?2 IS NULL",
                name.to_owned().into(),
                Value::Null,
            ),
            ChildQuery::Ordinals { first, last } => (
                "child_ordinal BETWEEN ?1 AND ?2 ORDER BY child_ordinal",
                i64::try_from(first).unwrap_or(i64::MAX).into(),
                i64::try_from(last).unwrap_or(i64::MAX).into(),
            ),
            ChildQuery::Workflows(limit) => (
                "child_ordinal IS NULL AND ?1 IS NULL ORDER BY record->>'$.owner' DESC LIMIT ?2",
                Value::Null,
                i64::try_from(limit).unwrap_or(i64::MAX).into(),
            ),
            ChildQuery::Page {
                before,
                archived,
                limit,
            } => (
                if archived {
                    "child_ordinal IS NOT NULL AND record->>'$.created' < ?1 ORDER BY record->>'$.created' DESC LIMIT ?2"
                } else {
                    "child_ordinal IS NOT NULL AND (status<>'terminal' OR record->>'$.once'=0) AND record->>'$.created' < ?1 ORDER BY record->>'$.created' DESC LIMIT ?2"
                },
                before
                    .and_then(|n| i64::try_from(n).ok())
                    .unwrap_or(i64::MAX)
                    .into(),
                i64::try_from(limit).unwrap_or(i64::MAX).into(),
            ),
        };
        self.read_transaction(|tx| {
            let sql_text=format!(
                "SELECT child_ordinal, record->>'$.created',record->>'$.owner',
                        record->>'$.terminal',status='terminal',task_key,record->>'$.activation'
                 FROM tasks WHERE conversation_id=rustx_conversation_row() AND kind='active_child' AND {suffix}"
            );
            let mut stmt=tx.prepare_cached(&sql_text).map_err(sql)?;
            let mut rows=stmt.query(params![p1,p2]).map_err(sql)?;
            let mut heads=Vec::new();
            while let Some(row)=rows.next().map_err(sql)? {
                let created=row.get(1).map_err(sql)?;
                let owner=fact(tx,&self.conversation_id,row.get(2).map_err(sql)?)?;
                let terminal=row.get::<_,Option<u64>>(3).map_err(sql)?
                    .map(|seq|fact(tx,&self.conversation_id,seq)).transpose()?;
                let agent:String=row.get(5).map_err(sql)?;
                let activation:String=row.get(6).map_err(sql)?;
                let RuntimeEvent::SubagentOwnershipCommitted{child_agent_id,subagent_id,parent_agent_id,child_conversation_id,workspace,admitted_authority,task_name,ownership,..}=&owner.event
                else {return Err(storage("invalid child ownership pointer"))};
                if child_agent_id.as_str()!=agent || subagent_id.as_str()!=activation {
                    return Err(storage("child ownership pointer changed identity"));
                }
                match ownership {
                    SubagentOwnershipKind::Normal if created!=owner.sequence=>{
                        let initial=fact(tx,&self.conversation_id,created)?;
                        if admitted_authority.is_some() || !matches!(&initial.event,RuntimeEvent::SubagentOwnershipCommitted{
                            child_agent_id:id,parent_agent_id:parent,child_conversation_id:conversation,
                            workspace:path,admitted_authority:Some(reference), task_name:name,
                            ownership:SubagentOwnershipKind::Normal, ..
                        } if id==child_agent_id && reference==id && parent==parent_agent_id &&
                            conversation==child_conversation_id && path==workspace && name==task_name){
                            return Err(storage("resumed child changed its admitted identity"));
                        }
                    }
                    SubagentOwnershipKind::Normal if admitted_authority.as_ref()==Some(child_agent_id) && task_name.is_some()=>{}
                    SubagentOwnershipKind::Workflow if admitted_authority.is_none() && task_name.is_none()=>{}
                    _=>return Err(storage("invalid initial child authority")),
                }
                heads.push(ChildHead{ordinal:row.get(0).map_err(sql)?,created,owner,terminal,settled:row.get(4).map_err(sql)?});
            }
            Ok(heads)
        })
    }

    pub fn pending_agent_admissions(&self) -> Result<Vec<RuntimeEventEnvelope>, Error> {
        self.read_transaction(|tx| {
            let query =
                "SELECT record->>0 FROM tasks WHERE conversation_id=rustx_conversation_row()
                       AND kind='agent_admission' AND status<>'terminal'";
            let mut stmt = tx.prepare_cached(query).map_err(sql)?;
            let mut rows = stmt.query([]).map_err(sql)?;
            let mut admissions = Vec::new();
            while let Some(row) = rows.next().map_err(sql)? {
                admissions.push(fact(tx, &self.conversation_id, row.get(0).map_err(sql)?)?);
            }
            Ok(admissions)
        })
    }

    /// Last suffix of the contiguous run containing this exact generated name.
    pub fn occupied_name_end(&self, name: &str) -> Result<Option<u64>, Error> {
        self.lock()?.query_row_cached(
            "SELECT record->>'$.suffix' FROM tasks WHERE conversation_id=rustx_conversation_row()
             AND kind='active_child' AND record->>'$.run' IS NOT NULL AND record->>'$.run'=(
                SELECT record->>'$.run' FROM tasks WHERE conversation_id=rustx_conversation_row()
                    AND kind='active_child' AND record->>'$.name'=?1
             ) ORDER BY record->>'$.suffix' DESC LIMIT 1",
            [name],|r|r.get(0)).optional().map_err(sql)
    }

    pub fn agent_name_taken(&self, name: &str) -> Result<bool, Error> {
        self.lock()?.query_row_cached(
            "SELECT 1 FROM tasks WHERE conversation_id=rustx_conversation_row() AND kind='active_child' AND record->>'$.name'=?1",
            [name],|_|Ok(())).optional().map(|found|found.is_some()).map_err(sql)
    }

    pub fn child_activation(&self, id: &SubagentId) -> Result<Option<ChildHead>, Error> {
        use crate::subagent_facts as f;
        self.read_transaction(|tx| {
            let Some(owner) = journal::find_event_by_id(tx, &f::subagent_ownership_event_id(id))?
            else {
                return Ok(None);
            };
            let RuntimeEvent::SubagentOwnershipCommitted { task_name, .. } = &owner.event else {
                return Err(storage("invalid child activation"));
            };
            let key = if task_name.is_some() {
                f::terminal_event_id(id)
            } else {
                f::terminal_settlement_event_id(id)
            };
            let terminal = journal::find_event_by_id(tx, &key)?;
            let settled =
                terminal.as_ref().is_some_and(|t| {
                    matches!(
                        &t.event,
                        RuntimeEvent::SubagentTerminalPublished {
                            physical_settlement_proven: true,
                            ..
                        } | RuntimeEvent::SubagentTerminalSettled {
                            physical_settlement_proven: true,
                            ..
                        }
                    )
                }) || journal::find_event_by_id(tx, &f::physical_settlement_event_id(id))?
                    .is_some();
            Ok(Some(ChildHead {
                ordinal: None,
                created: owner.sequence,
                owner,
                terminal,
                settled,
            }))
        })
    }
}

impl Session {
    /// Never reuse an activation that crashed before its first journal fact.
    pub fn consume_abandoned_ordinal(&self, ordinal: u64) -> Result<(), Error> {
        self.write_batch(move |tx|{
            tx.execute_cached("UPDATE conversations SET subagent_ordinal=max(subagent_ordinal,?1) WHERE id=rustx_conversation_row()", [ordinal]).map_err(sql)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::{
        query_work,
        test_support::{own_named_subagent, store, success_publication},
    };

    fn measure(store: &Session, operation: impl FnOnce()) -> i64 {
        query_work::capture(&store.lock().unwrap());
        operation();
        let work = query_work::finish(&store.lock().unwrap());
        for (statement, w) in &work {
            assert_eq!(
                (w.scans, w.sorts, w.automatic),
                (0, 0, 0),
                "{statement}: {w:?}"
            );
        }
        work.values().map(|w| w.total_steps).sum()
    }

    #[test]
    fn settled_child_history_does_not_expand_bootstrap_or_identity_lookup() {
        let store = store();
        let mut count = 0;
        let mut samples = Vec::new();
        for total in query_work::HISTORY_SIZES {
            while count < total {
                count += 1;
                let agent = AgentId::new(format!("agent-{count}"));
                let id = SubagentId::for_conversation(store.conversation_id(), count as u64);
                own_named_subagent(
                    &store,
                    &id,
                    &agent,
                    "/shared-workspace".into(),
                    rustx_events::runtime::subagent::AgentTaskName::parse(&format!(
                        "explore_{count}"
                    ))
                    .unwrap(),
                );
                let (report, event) = success_publication(&store, &id, &agent, "report");
                store.accept_subagent_terminal(report, event).unwrap();
            }
            query_work::capture(&store.lock().unwrap());
            let replay = crate::presentation::all_facts(
                &store,
                &[
                    "agent_activation_admission",
                    "subagent_ownership_committed",
                    "subagent_terminal_published",
                    "subagent_terminal_settled",
                    "subagent_physical_settlement_proven",
                ],
            )
            .unwrap();
            let old: i64 = query_work::finish(&store.lock().unwrap())
                .values()
                .map(|w| w.total_steps)
                .sum();
            assert_eq!(replay.len(), 2 * total);
            let bootstrap = measure(&store, || {
                assert_eq!(store.agent_frontier().unwrap().0, total);
                assert!(
                    store
                        .child_heads(ChildQuery::Unresolved)
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(store.pending_agent_admissions().unwrap(), []);
                assert_eq!(
                    store
                        .child_heads(ChildQuery::Ordinals {
                            first: total - 31,
                            last: total
                        })
                        .unwrap()
                        .len(),
                    32
                );
                assert!(
                    store
                        .child_heads(ChildQuery::Workflows(32))
                        .unwrap()
                        .is_empty()
                );
            });
            let lookup = measure(&store, || {
                assert_eq!(
                    store
                        .child_heads(ChildQuery::Agent(&AgentId::new("agent-1")))
                        .unwrap()
                        .len(),
                    1
                );
                assert!(!store.agent_name_taken("absent").unwrap());
                assert_eq!(
                    store.occupied_name_end("explore_1").unwrap(),
                    Some(total as u64)
                );
            });
            let page = measure(&store, || {
                for archived in [true, false] {
                    assert_eq!(
                        store
                            .child_heads(ChildQuery::Page {
                                before: None,
                                archived,
                                limit: 16
                            })
                            .unwrap()
                            .len(),
                        16
                    );
                }
            });
            eprintln!(
                "children={total} replay={old} bootstrap={bootstrap} lookup={lookup} page={page}"
            );
            samples.push((bootstrap, lookup, page));
        }
        assert!(samples.iter().all(|s| s == &samples[0]), "{samples:?}");
    }
}
